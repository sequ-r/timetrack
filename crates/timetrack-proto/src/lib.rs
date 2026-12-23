/* proto/lib.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! The wire contract and a client for the TimeTrack service.
//!
//! Both front ends depend on this rather than on each other, so the GUI
//! (an AppImage) and the CLI (bundled in that same image) agree on one
//! definition. It carries no GUI and no storage code.
//!
//! # One contract, on the local socket
//!
//! The service speaks exactly one wire now: the local socket (see
//! [`socket`], §16/ADR 0013), carrying these serde structs and the
//! typed [`ServiceError`] refusals. It grew from two D-Bus interfaces
//! (the JSON-in-string original and the typed `Entries2`, ADR 0012),
//! dual-served through the socket transition and retired with the
//! bus (#129); the shapes below are what all three generations shared,
//! so the contract survived both moves unchanged. The one bus use
//! left in this crate is `desktop_notify` — freedesktop notifications
//! are a D-Bus protocol, and they are the tray's surface, not the
//! service's.
//!
//! # The running timer is gone
//!
//! There is deliberately no `Running` field, `Start` or `Stop` method: every
//! entry is closed (REQUIREMENTS §7). The old stopwatch surface was removed
//! rather than deprecated, so nothing here can resurrect it.

use serde::{Deserialize, Serialize};
use std::time::Duration;

pub mod socket;

use socket::{Request as SocketRequest, Response as SocketResponse, SocketClient};

/// The app-id (desktop entry, notification icon). The service's wire
/// identity is its socket now (§16); this name lives on for the
/// desktop integration that still uses it.
pub const APP_ID: &str = "org.sequ.timetrack";

/// How long a method call may take before the client gives up on it.
///
/// zbus has no default method timeout, so without this a service that
/// accepts the connection and then never answers hangs the caller forever:
/// a client freezes inside its refresh and even quitting stops working
/// (issue #43, from the removed TUI).
///
/// Ten seconds is the trade-off. A healthy service answers a snapshot in
/// milliseconds, so ten seconds is three orders of magnitude more than it
/// needs -- a slow machine, a store with years of entries or a busy service
/// still answers well inside it -- while a wedged one surfaces as an error
/// the user can see within ten seconds instead of never.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// What a call that ran out of time says.
///
/// The service did not refuse: it stopped answering. The wording says so,
/// because "the service is not running" would send the user looking in the
/// wrong place.
const TIMEOUT_WORDING: &str = "the service did not answer in time";

/// How an entry was recorded, mirroring `timetrack_core::EntrySource`.
///
/// On the typed interface (#110) this travels as its string spelling
/// (`Manual`/`QuickAdd` — the same bytes the JSON form used), so the
/// signature is pinned to `s` rather than a variant box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EntrySource {
    Manual,
    QuickAdd,
    External,
}

/// One entry as seen by a client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryView {
    pub id: String,
    pub project_id: String,
    pub description: String,
    pub started_at: i64,
    /// Always present: entries are closed on creation (REQUIREMENTS §7).
    pub ended_at: i64,
    pub source: EntrySource,
    #[serde(default)]
    pub note: Option<String>,
}

impl EntryView {
    /// How long this entry ran. No `now` parameter, because nothing is
    /// running.
    pub fn duration_ms(&self) -> i64 {
        // Saturating, mirroring the core (#98): a view of a hand-edited or
        // hostile store must not panic a client that merely displays it.
        self.ended_at.saturating_sub(self.started_at).max(0)
    }

    /// Description, or a placeholder when the user left it empty.
    pub fn label(&self) -> &str {
        if self.description.is_empty() {
            "(no description)"
        } else {
            &self.description
        }
    }
}

/// One project as seen by a client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectView {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub colour: Option<u32>,
    #[serde(default)]
    pub archived: bool,
}

/// A registered external calendar/task source (§19). Socket-only for
/// now: sources are a new feature, so no D-Bus-era service could serve
/// them anyway.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceView {
    pub id: String,
    /// `ics_file` or `ics_url`.
    pub kind: String,
    pub locator: String,
    pub project_id: Option<String>,
    pub label: String,
    /// Whether the OS credential store holds this source's secret
    /// (#149). A service too old to send the field leaves it false.
    #[serde(default)]
    pub has_credential: bool,
    /// The non-secret login name the credential authenticates as, if any.
    #[serde(default)]
    pub username: Option<String>,
}

/// A secret crossing the socket (#149): the wire bytes are the plain
/// string, but `Debug` never prints it, so a logged request cannot
/// leak a credential into a log file.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(secret: impl Into<String>) -> Self {
        SecretString(secret.into())
    }

    /// The secret itself, for the one place that stores it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for SecretString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretString(redacted)")
    }
}

/// A fetched event/task awaiting (or past) decision (§19).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuggestionView {
    pub id: String,
    pub source_id: String,
    pub external_uid: String,
    /// `event` or `task`.
    pub kind: String,
    pub title: String,
    pub started_at: i64,
    pub ended_at: i64,
    /// `pending`, `confirmed`, or `dismissed`.
    pub status: String,
    pub entry_id: Option<String>,
}

/// What one refresh fetched: items seen, newly stored, and skipped by
/// the parser (no interval, no UID, unparseable). CalDAV refreshes
/// (#151) also update still-pending suggestions in place and withdraw
/// the ones their resource no longer holds; `.ics` refreshes leave
/// both at zero. A service too old to send a field leaves it zero
/// (or, for `skip_reasons`, empty).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RefreshView {
    pub fetched: usize,
    pub inserted: usize,
    pub skipped: usize,
    #[serde(default)]
    pub updated: usize,
    #[serde(default)]
    pub withdrawn: usize,
    /// Bounded explanations of skipped items; a service too old to
    /// send a field leaves it empty.
    #[serde(default)]
    pub skip_reasons: Vec<String>,
}

/// One CalDAV collection found by account discovery (#150): a URL the
/// user can register with `source-add --kind caldav` instead of
/// hand-constructing it, with the name and component kinds the server
/// advertises for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaldavCollectionView {
    pub url: String,
    pub display_name: String,
    /// Supported components (`VEVENT`, `VTODO`, ...), uppercased.
    pub components: Vec<String>,
}

/// One known peer device in the sync folder (#173, #175).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPeerView {
    pub device_id: String,
    pub last_published_at: i64,
    pub last_merged_through: i64,
    pub last_seen_at: i64,
    pub quarantined: bool,
    pub stale: bool,
    pub last_warning: Option<String>,
}

/// Current folder-sync state and tracked peers (#173).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncStatusView {
    pub enabled: bool,
    pub device_id: String,
    pub folder: Option<String>,
    pub has_key: bool,
    pub merged_through: i64,
    pub compacted_through: i64,
    pub last_sync_at: Option<i64>,
    pub last_error: Option<String>,
    pub needs_repair: bool,
    pub unresolved_conflicts: usize,
    pub peers: Vec<SyncPeerView>,
}

/// Outcome of enabling folder sync (#173).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncEnableResult {
    pub status: SyncStatusView,
    /// Present only when a new sync key was generated; omitted when joining.
    pub pairing_code: Option<String>,
    pub warnings: Vec<String>,
}

/// Outcome of one pull-merge-publish sync round (#173, #175).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncNowView {
    pub status: SyncStatusView,
    pub peers_read: usize,
    pub applied_changes: usize,
    pub new_conflicts: usize,
    pub compacted_tombstones: usize,
    pub warnings: Vec<String>,
}

/// One losing record preserved in the local conflict journal (#173).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncConflictView {
    pub id: String,
    pub kind: String,
    pub record_id: String,
    pub recorded_at: i64,
    pub loser_updated_at: i64,
    pub loser_device_id: String,
    pub winner_updated_at: i64,
    pub winner_device_id: String,
    pub summary: String,
    pub restored_at: Option<i64>,
}

/// Default maximum number of entries returned in a bounded [`Snapshot`].
pub const DEFAULT_SNAPSHOT_ENTRIES: usize = 200;

/// Totals for one period, mirroring `timetrack_core::aggregate::Totals`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TotalsView {
    pub total_ms: i64,
    pub per_project: std::collections::BTreeMap<String, i64>,
    pub entry_count: usize,
}

/// A consistent snapshot of the service's state.
///
/// One call, one point in time: a client renders this without the risk of
/// mixing a stale project list with fresh entries.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    /// All projects, including archived ones -- archived projects still
    /// contribute to historical totals (REQUIREMENTS §14), so a client
    /// filtering them out for display would lose the ability to show them.
    pub projects: Vec<ProjectView>,
    /// Entries, most recent first.
    pub entries: Vec<EntryView>,
    /// Totals for the ISO week containing `now`.
    pub week: TotalsView,
    /// Totals for the calendar month containing `now`.
    pub month: TotalsView,
    /// Totals across all time, per project as well as overall. The Projects
    /// tab reads its all-time column from here rather than re-summing
    /// `entries`, which may carry only recent entries.
    #[serde(default)]
    pub all: TotalsView,
    /// Total across all time.
    pub total_ms: i64,
    /// Local days whose summed time exceeds 24h, for the 24h warning
    /// (REQUIREMENTS §4). Values are local day indices.
    #[serde(default)]
    pub over_24h_days: Vec<i64>,
    /// The zone's UTC offset in milliseconds *at snapshot time*, so an old
    /// client without tz-database support can still bucket today the same
    /// way the service did.
    #[serde(default)]
    pub local_offset_ms: i64,
    /// The service's timezone name (`UTC`, `UTC+2`, or an IANA name such as
    /// `Europe/Rome`). Clients resolve per-instant offsets from this and
    /// parse typed local times only with it (#102). A service too old to
    /// send the field leaves it empty — detectable, so a new client can
    /// refuse instead of silently assuming UTC (the old serde default
    /// here) or the fixed `local_offset_ms`.
    #[serde(default)]
    pub tz: String,
    /// Persisted monotonic store revision when this snapshot was built.
    #[serde(default)]
    pub revision: u64,
    /// Total number of entries in the store (may exceed `entries.len()`
    /// when a snapshot is bounded).
    #[serde(default)]
    pub total_entries: usize,
}

/// One paged/filtered entry listing returned by `ListEntries`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntriesPage {
    pub entries: Vec<EntryView>,
    pub total: usize,
}

/// Composite GUI workspace refresh payload returned by `WorkspaceState`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceStateView {
    pub snapshot: Snapshot,
    pub sources: Vec<SourceView>,
    pub suggestions: Vec<SuggestionView>,
    pub sync_status: Option<SyncStatusView>,
    pub sync_conflicts: Vec<SyncConflictView>,
}

impl Snapshot {
    /// This-week and all-time totals for one project, both from the
    /// service's aggregates — never re-summed from [`Snapshot::entries`],
    /// which may carry only recent entries while the aggregates cover the
    /// whole store.
    ///
    /// Services older than the all-time breakdown send no `all` (it arrives
    /// as the default); for those, fall back to summing the snapshot's
    /// entries, which is exact only when the snapshot carries every entry.
    /// Unknown projects total zero either way.
    pub fn project_totals(&self, project_id: &str) -> (i64, i64) {
        let week = self.week.per_project.get(project_id).copied().unwrap_or(0);
        let all = match self.all.per_project.get(project_id).copied() {
            Some(ms) => ms,
            None if self.all.entry_count == 0 && !self.entries.is_empty() => self
                .entries
                .iter()
                .filter(|e| e.project_id == project_id)
                .map(|e| e.duration_ms())
                .sum(),
            None => 0,
        };
        (week, all)
    }
}

/// Convert a core entry into its wire representation.
pub fn entry_to_view(e: &timetrack_core::Entry) -> EntryView {
    EntryView {
        id: e.id.clone(),
        project_id: e.project_id.clone(),
        description: e.description.clone(),
        started_at: e.started_at,
        ended_at: e.ended_at,
        source: match e.source {
            timetrack_core::EntrySource::Manual => EntrySource::Manual,
            timetrack_core::EntrySource::QuickAdd => EntrySource::QuickAdd,
            timetrack_core::EntrySource::External => EntrySource::External,
        },
        note: e.note.clone(),
    }
}

/// Convert a core project into its wire representation.
pub fn project_to_view(p: &timetrack_core::Project) -> ProjectView {
    ProjectView {
        id: p.id.clone(),
        name: p.name.clone(),
        colour: p.colour,
        archived: p.archived,
    }
}

/// Why the service refused a call, in typed form.
///
/// This travels in the socket reply frame. `Display` reproduces exactly
/// the strings clients have always shown, so CLI output and scripts
/// keep matching: match on the variants, never on the text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
pub enum ServiceError {
    /// A rule refused the operation; the wording is the rule's own.
    #[error("{0}")]
    Rule(#[from] timetrack_core::RuleError),
    /// An export scope other than `week`, `month` or `all`.
    #[error("unknown export scope '{0}' (use week, month or all)")]
    UnknownExportScope(String),
    /// Persisting failed; the message is the storage layer's own wording.
    #[error("{0}")]
    Storage(String),
    /// A refusal from a service older than the typed errors: its plain-text
    /// message, kept verbatim for display.
    #[error("{0}")]
    Other(String),
}

/// Why a client call failed, without anyone matching on message text.
///
/// The `?` operator still converts this into `anyhow::Error` wherever the
/// caller only needs the wording, so call sites that just propagate errors
/// keep compiling unchanged.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClientError {
    /// The service refused the call: validation, bad scope, persist failure.
    /// `Display` is the service's own wording, unchanged from before.
    #[error("{0}")]
    Service(#[from] ServiceError),
    /// Nothing listens on the service socket: the service is not running.
    #[error("the timetrack service is not running")]
    NoService,
    /// The client and the service are different versions.
    #[error(
        "service spoke an unknown interface or method ({name}); client and service are different versions"
    )]
    VersionMismatch {
        /// What the peer answered with, named for the log line.
        name: String,
    },
    /// Any other transport-level failure, with its own wording.
    #[error("{0}")]
    Transport(String),
}

/// The "service is not running" guidance, shared by the GUI footer and
/// the tray tooltip so both clients say the same thing. Shown for
/// [`ClientError::NoService`].
///
/// The service ships inside the AppImage and starts with it: there is no
/// host install to point at, so the hint names the image, not a binary.
pub fn no_service_hint() -> String {
    "the timetrack service is not running. Launch the TimeTrack AppImage (it starts its bundled service), then retry".to_string()
}

/// Post a desktop notification (`org.freedesktop.Notifications`), best
/// effort by contract: callers use it to confirm work that has already
/// happened (a launcher quick-add, a tray that cannot appear), so a
/// missing notification daemon must surface as an error the caller can
/// log and drop — never as a reason to undo or fail the work itself.
/// Shared here, with the other client-facing helpers, so the CLI and
/// the tray speak to the notification server one way (#105).
#[cfg(all(target_os = "linux", feature = "desktop-notify"))]
pub fn desktop_notify(summary: &str, body: &str) -> Result<(), ClientError> {
    async_io::block_on(async {
        let unavailable = |e: zbus::Error| {
            ClientError::Transport(format!("notification server unavailable: {e}"))
        };
        let conn = zbus::connection::Builder::session()
            .build()
            .await
            .map_err(unavailable)?;
        let proxy = zbus::Proxy::new(
            &conn,
            "org.freedesktop.Notifications",
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
        )
        .await
        .map_err(unavailable)?;
        let hints: std::collections::HashMap<String, zbus::Variant<'_>> =
            std::collections::HashMap::new();
        proxy
            .call_method(
                "Notify",
                &(
                    "TimeTrack",
                    0u32,
                    "org.sequ.timetrack",
                    summary,
                    body,
                    Vec::<String>::new(),
                    hints,
                    -1i32,
                ),
            )
            .await
            .map_err(unavailable)?;
        Ok(())
    })
}

/// Non-Linux / feature-disabled stub for desktop notifications.
#[cfg(not(all(target_os = "linux", feature = "desktop-notify")))]
pub fn desktop_notify(_summary: &str, _body: &str) -> Result<(), ClientError> {
    Err(ClientError::Transport(
        "desktop notifications are only supported on Linux".into(),
    ))
}

/// The version-skew guidance, shared by the GUI footer and the tray
/// tooltip. Names the client (`GUI`, `tray`, ...) so each client states who
/// disagrees with the service. Shown for [`ClientError::VersionMismatch`].
pub fn version_mismatch_hint(client: &str) -> String {
    format!(
        "The {client} and the service are different versions.\nReinstall whichever one is older so both speak\nthe same socket protocol."
    )
}

/// A connection to the running service over its local socket (§16).
/// Cheap to clone — it is only a socket path; each call opens its own
/// connection (see `socket` module docs).
#[derive(Clone)]
pub struct Client {
    socket: SocketClient,
}

/// How a bounded wait for `Changed` ended (#103).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangedWait {
    /// The service announced a persisted mutation: refresh now.
    Changed,
    /// Nothing arrived inside the bound: the caller's turn to act.
    TimedOut,
    /// The stream ended (the connection went away): resubscribe or fall
    /// back to polling rather than spinning on a dead stream.
    Ended,
}

/// A subscription to the service's `Changed` announcements (#103).
///
/// Coalescing is inexact by design — two mutations may arrive as one
/// refresh — because the snapshot fetched after any signal is the
/// service's current state either way.
pub struct ChangedStream {
    rx: std::sync::mpsc::Receiver<u64>,
}

impl ChangedStream {
    /// Wait at most `bound` for the next `Changed`.
    pub fn wait_timeout(&mut self, bound: Duration) -> ChangedWait {
        match self.rx.recv_timeout(bound) {
            Ok(_) => ChangedWait::Changed,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => ChangedWait::TimedOut,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => ChangedWait::Ended,
        }
    }
}

impl Iterator for ChangedStream {
    type Item = u64;

    /// The next `Changed` revision, or `None` when the stream has ended.
    fn next(&mut self) -> Option<u64> {
        self.rx.recv().ok()
    }
}

impl Client {
    /// Connect to the service.
    ///
    /// This proves nothing yet — a socket client is just a path, so a
    /// missing service surfaces at the first method call as
    /// `NoService`. Every call carries [`CALL_TIMEOUT`], so a wedged
    /// service becomes an error, never a hang (issue #43).
    pub fn connect() -> Result<Self, ClientError> {
        Ok(Client {
            socket: SocketClient::at_default_path(),
        })
    }

    /// Verify that the listening service speaks [`socket::SOCKET_API_VERSION`].
    pub fn verify_version(&self) -> Result<(), ClientError> {
        self.socket.verify_version()
    }

    fn call(&self, request: SocketRequest) -> Result<SocketResponse, ClientError> {
        self.socket.call(request)
    }

    pub fn snapshot(&self) -> Result<Snapshot, ClientError> {
        self.call(SocketRequest::Snapshot)?.snapshot()
    }

    pub fn workspace_state(
        &self,
        since: Option<u64>,
        entry_limit: Option<usize>,
    ) -> Result<Option<WorkspaceStateView>, ClientError> {
        self.call(SocketRequest::WorkspaceState { since, entry_limit })?
            .workspace_state()
    }

    pub fn list_entries(
        &self,
        search: Option<&str>,
        offset: usize,
        limit: usize,
    ) -> Result<EntriesPage, ClientError> {
        self.call(SocketRequest::ListEntries {
            search: search.map(str::to_string),
            offset,
            limit,
        })?
        .entries_page()
    }

    /// Subscribe to the service's `Changed` announcements (#103).
    pub fn changed_stream(&self) -> Result<ChangedStream, ClientError> {
        let rx = self.socket.subscribe_changed_channel()?;
        Ok(ChangedStream { rx })
    }

    // --- the four v1 entry methods (REQUIREMENTS §5) ---

    pub fn add(
        &self,
        project_id: &str,
        description: &str,
        started_at: i64,
        ended_at: i64,
    ) -> Result<EntryView, ClientError> {
        self.call(SocketRequest::Add {
            project_id: project_id.into(),
            description: description.into(),
            started_at,
            ended_at,
        })?
        .entry()
    }

    pub fn add_duration(
        &self,
        project_id: &str,
        description: &str,
        duration_ms: i64,
    ) -> Result<EntryView, ClientError> {
        self.call(SocketRequest::AddDuration {
            project_id: project_id.into(),
            description: description.into(),
            duration_ms,
        })?
        .entry()
    }

    pub fn add_duration_ending(
        &self,
        project_id: &str,
        description: &str,
        duration_ms: i64,
        ended_at: i64,
    ) -> Result<EntryView, ClientError> {
        self.call(SocketRequest::AddDurationEnding {
            project_id: project_id.into(),
            description: description.into(),
            duration_ms,
            ended_at,
        })?
        .entry()
    }

    pub fn quick_add(&self, project_id: &str, duration_ms: i64) -> Result<EntryView, ClientError> {
        self.call(SocketRequest::QuickAdd {
            project_id: project_id.into(),
            duration_ms,
        })?
        .entry()
    }

    // --- editing ---

    pub fn set_times(
        &self,
        id: &str,
        started_at: i64,
        ended_at: i64,
    ) -> Result<EntryView, ClientError> {
        self.call(SocketRequest::SetTimes {
            id: id.into(),
            started_at,
            ended_at,
        })?
        .entry()
    }

    pub fn set_text(&self, id: &str, description: &str) -> Result<EntryView, ClientError> {
        self.call(SocketRequest::SetText {
            id: id.into(),
            description: description.into(),
        })?
        .entry()
    }

    pub fn set_project(&self, id: &str, project_id: &str) -> Result<EntryView, ClientError> {
        self.call(SocketRequest::SetProject {
            id: id.into(),
            project_id: project_id.into(),
        })?
        .entry()
    }

    pub fn undo_quick_add(&self, id: &str) -> Result<(), ClientError> {
        self.call(SocketRequest::UndoQuickAdd { id: id.into() })?
            .unit()
    }

    pub fn delete_entry(&self, id: &str) -> Result<(), ClientError> {
        self.call(SocketRequest::DeleteEntry { id: id.into() })?
            .unit()
    }

    pub fn split(&self, id: &str, at_ms: i64) -> Result<(EntryView, EntryView), ClientError> {
        self.call(SocketRequest::Split {
            id: id.into(),
            at_ms,
        })?
        .entry_pair()
    }

    pub fn merge(&self, ids: &[String]) -> Result<EntryView, ClientError> {
        self.call(SocketRequest::Merge { ids: ids.to_vec() })?
            .entry()
    }

    // --- projects ---

    pub fn add_project(&self, name: &str) -> Result<ProjectView, ClientError> {
        self.call(SocketRequest::AddProject { name: name.into() })?
            .project()
    }

    /// Rename and/or recolour a project. Empty `name` keeps the current
    /// name; `colour` -1 keeps, -2 clears (the service's sentinels).
    pub fn update_project(
        &self,
        id: &str,
        name: &str,
        colour: i64,
    ) -> Result<ProjectView, ClientError> {
        self.call(SocketRequest::UpdateProject {
            id: id.into(),
            name: name.into(),
            colour,
        })?
        .project()
    }

    pub fn set_archived(&self, id: &str, archived: bool) -> Result<ProjectView, ClientError> {
        self.call(SocketRequest::SetArchived {
            id: id.into(),
            archived,
        })?
        .project()
    }

    pub fn delete_project(&self, id: &str) -> Result<(), ClientError> {
        self.call(SocketRequest::DeleteProject { id: id.into() })?
            .unit()
    }

    // --- export ---

    pub fn export_csv(&self, scope: &str) -> Result<String, ClientError> {
        self.call(SocketRequest::ExportCsv {
            scope: scope.into(),
        })?
        .csv()
    }

    pub fn export_csv_at(&self, scope: &str, anchor_ms: i64) -> Result<String, ClientError> {
        self.call(SocketRequest::ExportCsvAt {
            scope: scope.into(),
            anchor_ms,
        })?
        .csv()
    }

    pub fn export_csv_range(&self, from_ms: i64, to_ms: i64) -> Result<String, ClientError> {
        self.call(SocketRequest::ExportCsvRange { from_ms, to_ms })?
            .csv()
    }

    // --- external sources (§19) ---

    pub fn add_source(
        &self,
        kind: &str,
        locator: &str,
        project_id: Option<&str>,
        label: &str,
    ) -> Result<SourceView, ClientError> {
        self.call(SocketRequest::AddSource {
            kind: kind.into(),
            locator: locator.into(),
            project_id: project_id.map(str::to_string),
            label: label.into(),
        })?
        .source()
    }

    pub fn update_source(
        &self,
        id: &str,
        kind: &str,
        locator: &str,
        project_id: Option<&str>,
        label: &str,
    ) -> Result<SourceView, ClientError> {
        self.call(SocketRequest::UpdateSource {
            id: id.into(),
            kind: kind.into(),
            locator: locator.into(),
            project_id: project_id.map(str::to_string),
            label: label.into(),
        })?
        .source()
    }

    pub fn sources(&self) -> Result<Vec<SourceView>, ClientError> {
        self.call(SocketRequest::ListSources)?.sources()
    }

    pub fn refresh_source(&self, id: Option<&str>) -> Result<RefreshView, ClientError> {
        self.call(SocketRequest::RefreshSource {
            id: id.map(str::to_string),
        })?
        .refresh()
    }

    pub fn suggestions(&self) -> Result<Vec<SuggestionView>, ClientError> {
        self.call(SocketRequest::ListSuggestions)?.suggestions()
    }

    pub fn confirm_suggestion(
        &self,
        id: &str,
        project_id: Option<&str>,
    ) -> Result<EntryView, ClientError> {
        self.call(SocketRequest::ConfirmSuggestion {
            id: id.into(),
            project_id: project_id.map(str::to_string),
        })?
        .entry()
    }

    pub fn dismiss_suggestion(&self, id: &str) -> Result<(), ClientError> {
        self.call(SocketRequest::DismissSuggestion { id: id.into() })?
            .unit()
    }

    pub fn set_source_credential(
        &self,
        id: &str,
        username: &str,
        secret: &str,
    ) -> Result<SourceView, ClientError> {
        self.call(SocketRequest::SetSourceCredential {
            id: id.into(),
            username: username.into(),
            secret: SecretString::new(secret),
        })?
        .source()
    }

    pub fn remove_source_credential(&self, id: &str) -> Result<SourceView, ClientError> {
        self.call(SocketRequest::RemoveSourceCredential { id: id.into() })?
            .source()
    }

    pub fn remove_source(&self, id: &str) -> Result<(), ClientError> {
        self.call(SocketRequest::RemoveSource { id: id.into() })?
            .unit()
    }

    /// Discover an account's CalDAV collections from a server, account,
    /// principal, or home URL (#150). `source_id` lends a registered
    /// source's stored credential to the discovery; without one the
    /// endpoint's userinfo and the headless env fallback apply.
    pub fn discover_caldav(
        &self,
        endpoint: &str,
        source_id: Option<&str>,
    ) -> Result<Vec<CaldavCollectionView>, ClientError> {
        self.call(SocketRequest::DiscoverCaldav {
            endpoint: endpoint.into(),
            source_id: source_id.map(str::to_string),
        })?
        .caldav_collections()
    }

    pub fn set_note(&self, id: &str, note: Option<&str>) -> Result<EntryView, ClientError> {
        self.call(SocketRequest::SetNote {
            id: id.into(),
            note: note.map(str::to_string),
        })?
        .entry()
    }

    pub fn sync_enable(
        &self,
        folder: &str,
        pairing_code: Option<&str>,
    ) -> Result<SyncEnableResult, ClientError> {
        self.call(SocketRequest::SyncEnable {
            folder: folder.into(),
            pairing_code: pairing_code.map(str::to_string),
        })?
        .sync_enable()
    }

    pub fn sync_status(&self) -> Result<SyncStatusView, ClientError> {
        self.call(SocketRequest::SyncStatus)?.sync_status()
    }

    pub fn sync_now(&self) -> Result<SyncNowView, ClientError> {
        self.call(SocketRequest::SyncNow)?.sync_now()
    }

    pub fn sync_unpair(&self, delete_file: bool) -> Result<(), ClientError> {
        self.call(SocketRequest::SyncUnpair { delete_file })?.unit()
    }

    pub fn sync_show_code(&self) -> Result<String, ClientError> {
        self.call(SocketRequest::SyncShowCode)?.sync_code()
    }

    pub fn sync_rotate_key(&self) -> Result<String, ClientError> {
        self.call(SocketRequest::SyncRotateKey)?.sync_code()
    }

    pub fn sync_conflicts(
        &self,
        include_restored: bool,
    ) -> Result<Vec<SyncConflictView>, ClientError> {
        self.call(SocketRequest::SyncConflicts { include_restored })?
            .sync_conflicts()
    }

    pub fn sync_restore_conflict(&self, id: &str) -> Result<(), ClientError> {
        self.call(SocketRequest::SyncRestoreConflict { id: id.into() })?
            .unit()
    }

    pub fn sync_repair(&self) -> Result<SyncNowView, ClientError> {
        self.call(SocketRequest::SyncRepair)?.sync_now()
    }

    /// Poll until the service answers, or give up.
    ///
    /// The first method call is what proves the service, so that is
    /// what this waits for. One auto-spawn attempt (§16) is made along
    /// the way: the AppRun script used to be the only thing that ever
    /// started the service, so a bare CLI launch outside it met a dead
    /// store. Gives up with the shared "not running" guidance.
    pub fn wait_for_service(timeout: Duration) -> anyhow::Result<Self> {
        let deadline = std::time::Instant::now() + timeout;
        let mut spawned = false;
        loop {
            let client = Client::connect()?;
            match client.verify_version() {
                Ok(()) => return Ok(client),
                Err(ClientError::NoService) => {
                    if !spawned {
                        socket::try_spawn_service();
                        spawned = true;
                    }
                }
                Err(e) => return Err(anyhow::Error::new(e)),
            }
            if std::time::Instant::now() >= deadline {
                anyhow::bail!("{}", no_service_hint());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry() -> EntryView {
        EntryView {
            id: "e1".into(),
            project_id: "p1".into(),
            description: "work".into(),
            started_at: 1_000,
            ended_at: 4_500,
            source: EntrySource::Manual,
            note: None,
        }
    }

    #[test]
    fn snapshot_round_trips_through_json() {
        // Clients deserialise exactly this shape, so a struct change that
        // breaks the round trip would break them at runtime.
        let mut snap = Snapshot {
            entries: vec![entry()],
            local_offset_ms: 3_600_000,
            ..Default::default()
        };
        snap.projects.push(ProjectView {
            id: "p1".into(),
            name: "Work".into(),
            colour: Some(0x2ea043),
            archived: false,
        });
        snap.week.total_ms = 3_500;
        snap.all.total_ms = 3_500;
        snap.all.per_project.insert("p1".into(), 3_500);
        snap.all.entry_count = 1;
        let text = serde_json::to_string(&snap).unwrap();
        assert_eq!(serde_json::from_str::<Snapshot>(&text).unwrap(), snap);
    }

    #[test]
    fn default_snapshot_is_empty_but_valid() {
        let text = serde_json::to_string(&Snapshot::default()).unwrap();
        let back: Snapshot = serde_json::from_str(&text).unwrap();
        assert!(back.entries.is_empty());
        assert!(back.projects.is_empty());
        assert_eq!(back.total_ms, 0);
    }

    #[test]
    fn refresh_view_defaults_missing_fields_and_round_trips() {
        // A service too old to send `updated`, `withdrawn`, or
        // `skip_reasons` still deserializes over the JSON socket frames.
        let old: RefreshView =
            serde_json::from_str(r#"{"fetched":3,"inserted":1,"skipped":2}"#).unwrap();
        assert_eq!(
            old,
            RefreshView {
                fetched: 3,
                inserted: 1,
                skipped: 2,
                updated: 0,
                withdrawn: 0,
                skip_reasons: Vec::new(),
            }
        );
        let current = RefreshView {
            skip_reasons: vec!["Meeting: missing UID".into(), "Holiday: all-day".into()],
            ..old
        };
        let text = serde_json::to_string(&current).unwrap();
        assert_eq!(serde_json::from_str::<RefreshView>(&text).unwrap(), current);
        assert_eq!(
            crate::socket::SOCKET_API_VERSION,
            2,
            "additive defaulted field keeps socket API v2"
        );
    }

    #[test]
    fn a_snapshot_without_a_tz_field_is_detectably_nameless() {
        // #102: an old service's JSON has no `tz` field. It must arrive
        // empty — never defaulted to "UTC" — so a new client can refuse
        // to parse typed local times against a guessed zone.
        let back: Snapshot = serde_json::from_str(
            r#"{"projects":[],"entries":[],"week":{"total_ms":0,"per_project":{},"entry_count":0},"month":{"total_ms":0,"per_project":{},"entry_count":0},"total_ms":0}"#,
        )
        .unwrap();
        assert_eq!(back.tz, "");
    }

    #[test]
    fn duration_needs_no_clock() {
        assert_eq!(entry().duration_ms(), 3_500);
    }

    #[test]
    fn negative_duration_clamps_to_zero() {
        let mut e = entry();
        e.started_at = 5_000;
        e.ended_at = 1_000;
        assert_eq!(e.duration_ms(), 0);
    }

    #[test]
    fn empty_description_gets_a_placeholder() {
        let mut e = entry();
        e.description = String::new();
        assert_eq!(e.label(), "(no description)");
    }

    #[test]
    fn there_is_no_running_entry_on_the_wire() {
        // A regression guard: the stopwatch's `running` field must not creep
        // back into the contract, because it would imply a state that no
        // longer exists in the model.
        let text = serde_json::to_string(&Snapshot::default()).unwrap();
        assert!(
            !text.contains("running"),
            "unexpected running field: {text}"
        );
    }

    #[test]
    fn entry_conversion_preserves_the_source() {
        let core = timetrack_core::Entry {
            id: "e9".into(),
            project_id: "p2".into(),
            description: "note".into(),
            started_at: 5,
            ended_at: 10,
            source: timetrack_core::EntrySource::QuickAdd,
            note: Some("n".into()),
        };
        let view = entry_to_view(&core);
        assert_eq!(view.source, EntrySource::QuickAdd);
        assert_eq!(view.duration_ms(), 5);
        assert_eq!(view.note.as_deref(), Some("n"));
    }

    #[test]
    fn totals_view_round_trips() {
        let mut t = TotalsView {
            total_ms: 100,
            entry_count: 1,
            ..Default::default()
        };
        t.per_project.insert("p1".into(), 100);
        let text = serde_json::to_string(&t).unwrap();
        assert_eq!(serde_json::from_str::<TotalsView>(&text).unwrap(), t);
    }

    fn snapshot_with_truncated_entries() -> Snapshot {
        // A large store: the snapshot carries one recent entry, but the
        // service aggregates cover all three hours on p1.
        let mut snap = Snapshot {
            entries: vec![EntryView {
                project_id: "p1".into(),
                ended_at: 3_600_000,
                ..entry()
            }],
            ..Default::default()
        };
        snap.week.per_project.insert("p1".into(), 3_600_000);
        snap.week.total_ms = 3_600_000;
        snap.week.entry_count = 1;
        snap.all.per_project.insert("p1".into(), 3 * 3_600_000);
        snap.all.total_ms = 3 * 3_600_000;
        snap.all.entry_count = 3;
        snap.total_ms = 3 * 3_600_000;
        snap
    }

    #[test]
    fn project_totals_come_from_service_aggregates() {
        // The all-time column must not be re-summed from `entries`: with a
        // truncated entry list that would under-report.
        let snap = snapshot_with_truncated_entries();
        assert_eq!(snap.project_totals("p1"), (3_600_000, 3 * 3_600_000));
    }

    #[test]
    fn project_totals_fall_back_for_old_services() {
        // A service predating the all-time breakdown sends no `all`: the
        // entries are then the only source, so sum them as before.
        let mut snap = Snapshot {
            entries: vec![entry(), entry()],
            ..Default::default()
        };
        snap.week.per_project.insert("p1".into(), 7_000);
        assert_eq!(snap.project_totals("p1"), (7_000, 7_000));
    }

    #[test]
    fn project_totals_are_zero_when_there_is_nothing() {
        assert_eq!(Snapshot::default().project_totals("p1"), (0, 0));
        // A project the service never saw totals zero, not the fallback:
        // the aggregates are populated, so `entries` stay out of it.
        let snap = snapshot_with_truncated_entries();
        assert_eq!(snap.project_totals("nope"), (0, 0));
    }

    // --- shared client guidance ---

    #[test]
    fn service_hints_are_shared_client_wording() {
        // The GUI footer and the tray tooltip render these verbatim, so
        // both clients say the same thing: pin the exact strings here.
        assert_eq!(
            no_service_hint(),
            "the timetrack service is not running. Launch the TimeTrack AppImage (it starts its bundled service), then retry"
        );
        assert_eq!(
            version_mismatch_hint("GUI"),
            "The GUI and the service are different versions.\nReinstall whichever one is older so both speak\nthe same socket protocol."
        );
        assert!(
            version_mismatch_hint("tray").starts_with("The tray and the service"),
            "each client names itself"
        );
    }

    // --- typed errors ---

    #[test]
    fn service_errors_keep_their_display_strings() {
        // CLI output and scripts match on these wordings, so the typed enum
        // must reproduce them exactly.
        assert_eq!(
            ServiceError::Rule(timetrack_core::RuleError::DuplicateProject("Work".into()))
                .to_string(),
            "a project named 'Work' already exists"
        );
        assert_eq!(
            ServiceError::Rule(timetrack_core::RuleError::NegativeDuration).to_string(),
            "an entry must not end before it starts"
        );
        assert_eq!(
            ServiceError::Rule(timetrack_core::RuleError::NotQuickAdd("e1".into())).to_string(),
            "entry 'e1' was not created by a quick add, so it cannot be undone"
        );
        assert_eq!(
            ServiceError::UnknownExportScope("everything".into()).to_string(),
            "unknown export scope 'everything' (use week, month or all)"
        );
        assert_eq!(
            ServiceError::Storage("could not write /s: denied".into()).to_string(),
            "could not write /s: denied"
        );
    }

    #[test]
    fn client_errors_convert_for_propagating_callers() {
        // Call sites that only use `?` keep working: the wording survives.
        fn propagated() -> anyhow::Result<()> {
            Err(ClientError::NoService)?;
            Ok(())
        }
        assert!(propagated().is_err());
        assert_eq!(
            ClientError::Service(ServiceError::Rule(
                timetrack_core::RuleError::NegativeDuration
            ))
            .to_string(),
            "an entry must not end before it starts"
        );
    }

    // --- source credentials (#149) ---

    #[test]
    fn a_secret_never_prints_but_still_travels() {
        let secret = SecretString::new("s3cr3t");
        assert_eq!(format!("{secret:?}"), "SecretString(redacted)");
        assert_eq!(secret.expose(), "s3cr3t");
        // The wire bytes are the plain string, transparently.
        let text = serde_json::to_string(&secret).unwrap();
        assert_eq!(text, "\"s3cr3t\"");
        assert_eq!(serde_json::from_str::<SecretString>(&text).unwrap(), secret);
        // And a request carrying one is safe to log.
        let request = SocketRequest::SetSourceCredential {
            id: "src-1".into(),
            username: "alice".into(),
            secret,
        };
        let debug = format!("{request:?}");
        assert!(
            !debug.contains("s3cr3t"),
            "a logged request must not leak the secret: {debug}"
        );
        assert!(debug.contains("alice"), "non-secrets still print: {debug}");
        let back: SocketRequest =
            serde_json::from_str(&serde_json::to_string(&request).unwrap()).unwrap();
        assert_eq!(back, request);
    }

    // --- CalDAV discovery (#150) ---

    #[test]
    fn discovered_collections_round_trip() {
        let view = CaldavCollectionView {
            url: "https://cal.test/u/work/".into(),
            display_name: "Work".into(),
            components: vec!["VEVENT".into()],
        };
        let text = serde_json::to_string(&view).unwrap();
        assert_eq!(
            serde_json::from_str::<CaldavCollectionView>(&text).unwrap(),
            view
        );
        let request = SocketRequest::DiscoverCaldav {
            endpoint: "https://cal.test/".into(),
            source_id: Some("src-1".into()),
        };
        let back: SocketRequest =
            serde_json::from_str(&serde_json::to_string(&request).unwrap()).unwrap();
        assert_eq!(back, request);
        let response = socket::Response::CaldavCollections(vec![view.clone()]);
        assert_eq!(response.caldav_collections().unwrap(), [view]);
    }

    #[test]
    fn a_source_view_without_credential_fields_reads_as_unset() {
        // An old service's JSON has no `has_credential`/`username`: it
        // reads as no credential, never as a defaulted something.
        let back: SourceView = serde_json::from_str(
            r#"{"id":"src-1","kind":"caldav","locator":"https://x/","project_id":null,"label":"Cal"}"#,
        )
        .unwrap();
        assert!(!back.has_credential);
        assert_eq!(back.username, None);
    }

    // --- sync wire types (#173) ---

    #[test]
    fn sync_wire_types_round_trip() {
        let status = SyncStatusView {
            enabled: true,
            device_id: "0123456789abcdef0123456789abcdef".into(),
            folder: Some("/tmp/sync".into()),
            has_key: true,
            merged_through: 1_700_000_000_000,
            compacted_through: 0,
            last_sync_at: Some(1_700_000_001_000),
            last_error: None,
            needs_repair: false,
            unresolved_conflicts: 1,
            peers: vec![SyncPeerView {
                device_id: "fedcba9876543210fedcba9876543210".into(),
                last_published_at: 1_700_000_000_000,
                last_merged_through: 1_699_999_000_000,
                last_seen_at: 1_700_000_001_000,
                quarantined: false,
                stale: false,
                last_warning: None,
            }],
        };
        let enable = SyncEnableResult {
            status: status.clone(),
            pairing_code: Some("ABCD-EFGH".into()),
            warnings: vec!["peer warn".into()],
        };
        assert_eq!(
            serde_json::from_str::<SyncEnableResult>(&serde_json::to_string(&enable).unwrap())
                .unwrap(),
            enable
        );
        let now = SyncNowView {
            status: status.clone(),
            peers_read: 1,
            applied_changes: 2,
            new_conflicts: 1,
            compacted_tombstones: 0,
            warnings: vec![],
        };
        assert_eq!(
            serde_json::from_str::<SyncNowView>(&serde_json::to_string(&now).unwrap()).unwrap(),
            now
        );
        let conflict = SyncConflictView {
            id: "c1".into(),
            kind: "entry".into(),
            record_id: "e1".into(),
            recorded_at: 1_700_000_000_100,
            loser_updated_at: 1_700_000_000_000,
            loser_device_id: status.device_id.clone(),
            winner_updated_at: 1_700_000_000_050,
            winner_device_id: status.peers[0].device_id.clone(),
            summary: "Work · 1h".into(),
            restored_at: None,
        };
        assert_eq!(
            serde_json::from_str::<SyncConflictView>(&serde_json::to_string(&conflict).unwrap())
                .unwrap(),
            conflict
        );

        for req in [
            SocketRequest::SyncEnable {
                folder: "/tmp/sync".into(),
                pairing_code: Some("ABCD-EFGH".into()),
            },
            SocketRequest::SyncStatus,
            SocketRequest::SyncNow,
            SocketRequest::SyncUnpair { delete_file: true },
            SocketRequest::SyncShowCode,
            SocketRequest::SyncRotateKey,
            SocketRequest::SyncConflicts {
                include_restored: false,
            },
            SocketRequest::SyncRestoreConflict { id: "c1".into() },
            SocketRequest::SyncRepair,
        ] {
            let back: SocketRequest =
                serde_json::from_str(&serde_json::to_string(&req).unwrap()).unwrap();
            assert_eq!(back, req);
        }

        assert_eq!(
            socket::Response::SyncStatus(Box::new(status.clone()))
                .sync_status()
                .unwrap(),
            status
        );
        assert_eq!(
            socket::Response::SyncEnable(Box::new(enable.clone()))
                .sync_enable()
                .unwrap(),
            enable
        );
        assert_eq!(
            socket::Response::SyncNow(Box::new(now.clone()))
                .sync_now()
                .unwrap(),
            now
        );
        assert_eq!(
            socket::Response::SyncCode("ABCD".into())
                .sync_code()
                .unwrap(),
            "ABCD"
        );
        assert_eq!(
            socket::Response::SyncConflicts(vec![conflict.clone()])
                .sync_conflicts()
                .unwrap(),
            [conflict]
        );
    }

    // --- the call timeout ---

    #[test]
    fn the_call_timeout_is_ten_seconds() {
        // Pinned: the value is a deliberate trade-off, not an accident. It
        // has to be long enough that a slow but healthy service never trips
        // it (a snapshot takes milliseconds), and short enough that a wedged
        // service is reported rather than waited on forever.
        assert_eq!(CALL_TIMEOUT, Duration::from_secs(10));
        assert!(CALL_TIMEOUT >= Duration::from_secs(5));
        assert!(CALL_TIMEOUT <= Duration::from_secs(30));
    }
}
