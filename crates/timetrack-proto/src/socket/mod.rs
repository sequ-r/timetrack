/* proto/socket/mod.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! The local-socket transport (REQUIREMENTS §16, ADR 0013).
//!
//! Typed RPC contract and framed JSON stream over a per-user Unix socket on
//! Unix or a per-user ACL-restricted named pipe on Windows.
//!
//! # Wire shape
//!
//! One request per connection, deliberately: connect, send one
//! length-prefixed JSON [`Frame`], read one reply frame, close. There
//! is no multiplexing to get wrong, a wedged connection holds nothing
//! hostage, and the connect cost is invisible at this app's call rates
//! (a handful of actions a minute, a 30 s fallback poll). The one
//! long-lived connection is a subscription: send
//! [`Request::SubscribeChanged`] and the service holds the connection
//! open, writing one [`Frame::Changed`] per persisted mutation.
//!
//! # Which socket
//!
//! `TIMETRACK_SOCKET` wins when set (test rigs, explicit user choice);
//! otherwise `$XDG_RUNTIME_DIR/timetrack.sock` on Unix (falling back to
//! the temp dir keyed by OS UID / user / home) or
//! `%LOCALAPPDATA%\timetrack\timetrack.sock` on Windows (falling back to
//! the temp dir keyed by Windows user identity) so two users on one
//! machine never share a path. The service and every client derive it
//! through [`socket_path`], so they cannot disagree.

mod transport;

#[cfg(test)]
mod tests;

pub use transport::{
    ConnStream, Listener, SocketClient, set_read_timeout, socket_path, try_spawn_service,
};

use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

use super::{
    ClientError, EntriesPage, EntryView, ProjectView, RefreshView, ServiceError, Snapshot,
    SourceView, SuggestionView, SyncConflictView, SyncEnableResult, SyncNowView, SyncStatusView,
    WorkspaceStateView,
};

/// The socket protocol revision an `ApiVersion` reply reports. Bump
/// when a [`Request`]/[`Response`] shape changes; clients treat any
/// other value as a version mismatch.
pub const SOCKET_API_VERSION: u32 = 2;

/// Environment override for the socket path (test rigs above all: a rig
/// must never reach the developer's real service).
pub const SOCKET_ENV: &str = "TIMETRACK_SOCKET";

/// Set (to anything) to forbid clients from auto-spawning the service.
pub const NO_AUTOSPAWN_ENV: &str = "TIMETRACK_NO_AUTOSPAWN";

/// Largest frame either side will read. The 10-year snapshot measured
/// 5.5 MB as JSON (ADR 0012); this is an order of magnitude of headroom
/// and still refuses a hostile or wedged peer's endless frame.
pub const MAX_FRAME_BYTES: u32 = 64 * 1024 * 1024;

/// One service call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    ApiVersion,
    Snapshot,
    WorkspaceState {
        since: Option<u64>,
        entry_limit: Option<usize>,
    },
    ListEntries {
        search: Option<String>,
        offset: usize,
        limit: usize,
    },
    SubscribeChanged,
    Add {
        project_id: String,
        description: String,
        started_at: i64,
        ended_at: i64,
    },
    AddDuration {
        project_id: String,
        description: String,
        duration_ms: i64,
    },
    AddDurationEnding {
        project_id: String,
        description: String,
        duration_ms: i64,
        ended_at: i64,
    },
    QuickAdd {
        project_id: String,
        duration_ms: i64,
    },
    SetTimes {
        id: String,
        started_at: i64,
        ended_at: i64,
    },
    SetText {
        id: String,
        description: String,
    },
    SetProject {
        id: String,
        project_id: String,
    },
    UndoQuickAdd {
        id: String,
    },
    DeleteEntry {
        id: String,
    },
    Split {
        id: String,
        at_ms: i64,
    },
    Merge {
        ids: Vec<String>,
    },
    AddProject {
        name: String,
    },
    UpdateProject {
        id: String,
        name: String,
        colour: i64,
    },
    SetArchived {
        id: String,
        archived: bool,
    },
    DeleteProject {
        id: String,
    },
    ExportCsv {
        scope: String,
    },
    ExportCsvAt {
        scope: String,
        anchor_ms: i64,
    },
    ExportCsvRange {
        from_ms: i64,
        to_ms: i64,
    },
    // --- external sources (§19, socket-only) ---
    AddSource {
        kind: String,
        locator: String,
        project_id: Option<String>,
        label: String,
    },
    UpdateSource {
        id: String,
        kind: String,
        locator: String,
        project_id: Option<String>,
        label: String,
    },
    ListSources,
    RefreshSource {
        /// `None` refreshes every source.
        id: Option<String>,
    },
    ListSuggestions,
    ConfirmSuggestion {
        id: String,
        project_id: Option<String>,
    },
    DismissSuggestion {
        id: String,
    },
    SetSourceCredential {
        id: String,
        username: String,
        secret: super::SecretString,
    },
    RemoveSourceCredential {
        id: String,
    },
    RemoveSource {
        id: String,
    },
    DiscoverCaldav {
        /// A server, account, principal, or home URL to discover from.
        endpoint: String,
        /// Borrow this source's stored credential for the discovery
        /// (its username and secret); without one the endpoint's
        /// userinfo and the headless env fallback apply, as in fetch.
        source_id: Option<String>,
    },
    SetNote {
        id: String,
        note: Option<String>,
    },
    /// Enable folder sync (#173), generating a new key or joining with `pairing_code`.
    SyncEnable {
        folder: String,
        pairing_code: Option<String>,
    },
    SyncStatus,
    SyncNow,
    SyncUnpair {
        delete_file: bool,
    },
    SyncShowCode,
    SyncRotateKey,
    SyncConflicts {
        include_restored: bool,
    },
    SyncRestoreConflict {
        id: String,
    },
    /// Drop stale departed/pre-compaction state against active peers and reseed (#175).
    SyncRepair,
}

/// One call's successful answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Response {
    ApiVersion(u32),
    Snapshot(Box<Snapshot>),
    WorkspaceState(Box<WorkspaceStateView>),
    Unchanged(u64),
    EntriesPage(EntriesPage),
    Entry(Box<EntryView>),
    EntryPair(Box<EntryView>, Box<EntryView>),
    Project(Box<ProjectView>),
    Csv(String),
    Unit,
    Subscribed,
    Source(Box<SourceView>),
    Sources(Vec<SourceView>),
    Suggestions(Vec<SuggestionView>),
    Refresh(RefreshView),
    CaldavCollections(Vec<super::CaldavCollectionView>),
    SyncStatus(Box<SyncStatusView>),
    SyncEnable(Box<SyncEnableResult>),
    SyncNow(Box<SyncNowView>),
    SyncCode(String),
    SyncConflicts(Vec<SyncConflictView>),
}

impl Response {
    fn mismatch(self, what: &str) -> ClientError {
        ClientError::Transport(format!(
            "the service answered a socket call with the wrong shape (wanted {what})"
        ))
    }

    pub fn snapshot(self) -> Result<Snapshot, ClientError> {
        match self {
            Response::Snapshot(s) => Ok(*s),
            other => Err(other.mismatch("a snapshot")),
        }
    }

    pub fn workspace_state(self) -> Result<Option<WorkspaceStateView>, ClientError> {
        match self {
            Response::WorkspaceState(w) => Ok(Some(*w)),
            Response::Unchanged(_) => Ok(None),
            other => Err(other.mismatch("workspace state")),
        }
    }

    pub fn entries_page(self) -> Result<EntriesPage, ClientError> {
        match self {
            Response::EntriesPage(p) => Ok(p),
            other => Err(other.mismatch("an entries page")),
        }
    }

    pub fn entry(self) -> Result<EntryView, ClientError> {
        match self {
            Response::Entry(e) => Ok(*e),
            other => Err(other.mismatch("an entry")),
        }
    }

    pub fn entry_pair(self) -> Result<(EntryView, EntryView), ClientError> {
        match self {
            Response::EntryPair(a, b) => Ok((*a, *b)),
            other => Err(other.mismatch("an entry pair")),
        }
    }

    pub fn project(self) -> Result<ProjectView, ClientError> {
        match self {
            Response::Project(p) => Ok(*p),
            other => Err(other.mismatch("a project")),
        }
    }

    pub fn csv(self) -> Result<String, ClientError> {
        match self {
            Response::Csv(s) => Ok(s),
            other => Err(other.mismatch("csv text")),
        }
    }

    pub fn unit(self) -> Result<(), ClientError> {
        match self {
            Response::Unit => Ok(()),
            other => Err(other.mismatch("no reply value")),
        }
    }

    pub fn source(self) -> Result<SourceView, ClientError> {
        match self {
            Response::Source(s) => Ok(*s),
            other => Err(other.mismatch("a source")),
        }
    }

    pub fn sources(self) -> Result<Vec<SourceView>, ClientError> {
        match self {
            Response::Sources(s) => Ok(s),
            other => Err(other.mismatch("sources")),
        }
    }

    pub fn suggestions(self) -> Result<Vec<SuggestionView>, ClientError> {
        match self {
            Response::Suggestions(s) => Ok(s),
            other => Err(other.mismatch("suggestions")),
        }
    }

    pub fn refresh(self) -> Result<RefreshView, ClientError> {
        match self {
            Response::Refresh(r) => Ok(r),
            other => Err(other.mismatch("a refresh tally")),
        }
    }

    pub fn caldav_collections(self) -> Result<Vec<super::CaldavCollectionView>, ClientError> {
        match self {
            Response::CaldavCollections(c) => Ok(c),
            other => Err(other.mismatch("discovered collections")),
        }
    }

    pub fn sync_status(self) -> Result<SyncStatusView, ClientError> {
        match self {
            Response::SyncStatus(s) => Ok(*s),
            other => Err(other.mismatch("a sync status")),
        }
    }

    pub fn sync_enable(self) -> Result<SyncEnableResult, ClientError> {
        match self {
            Response::SyncEnable(r) => Ok(*r),
            other => Err(other.mismatch("a sync enable result")),
        }
    }

    pub fn sync_now(self) -> Result<SyncNowView, ClientError> {
        match self {
            Response::SyncNow(r) => Ok(*r),
            other => Err(other.mismatch("a sync result")),
        }
    }

    pub fn sync_code(self) -> Result<String, ClientError> {
        match self {
            Response::SyncCode(c) => Ok(c),
            other => Err(other.mismatch("a sync pairing code")),
        }
    }

    pub fn sync_conflicts(self) -> Result<Vec<SyncConflictView>, ClientError> {
        match self {
            Response::SyncConflicts(c) => Ok(c),
            other => Err(other.mismatch("sync conflicts")),
        }
    }
}

/// One length-prefixed message on a socket connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Frame {
    Request(Request),
    /// A call's outcome: the value, or the service's refusal, typed
    /// on the wire.
    Reply(Result<Response, ServiceError>),
    /// A persisted mutation happened at the given store revision.
    Changed(u64),
}

pub(super) enum ReadOutcome {
    Frame(Option<Frame>),
    DecodeError(String),
}

pub(super) fn read_frame_outcome(r: &mut impl Read) -> Result<ReadOutcome, ClientError> {
    let mut len_buf = [0u8; 4];
    match r.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
            return Ok(ReadOutcome::Frame(None));
        }
        Err(e) => return Err(map_io(e)),
    }
    let len = u32::from_be_bytes(len_buf);
    if len > MAX_FRAME_BYTES {
        return Err(ClientError::Transport(format!(
            "socket frame of {len} bytes exceeds the {MAX_FRAME_BYTES}-byte cap"
        )));
    }
    let mut body = vec![0u8; len as usize];
    r.read_exact(&mut body).map_err(map_io)?;
    match serde_json::from_slice(&body) {
        Ok(frame) => Ok(ReadOutcome::Frame(Some(frame))),
        Err(e) => Ok(ReadOutcome::DecodeError(e.to_string())),
    }
}

/// Write one frame: a big-endian u32 length, then the JSON payload.
pub fn write_frame(w: &mut impl Write, frame: &Frame) -> Result<(), ClientError> {
    let body = serde_json::to_vec(frame).map_err(|e| ClientError::Transport(e.to_string()))?;
    let len = u32::try_from(body.len())
        .map_err(|_| ClientError::Transport("socket frame too large".into()))?;
    w.write_all(&len.to_be_bytes())
        .and_then(|()| w.write_all(&body))
        .and_then(|()| w.flush())
        .map_err(map_io)
}

/// Read one frame. `Ok(None)` is a clean end of connection.
pub fn read_frame(r: &mut impl Read) -> Result<Option<Frame>, ClientError> {
    match read_frame_outcome(r)? {
        ReadOutcome::Frame(frame) => Ok(frame),
        ReadOutcome::DecodeError(e) => Err(ClientError::Transport(e)),
    }
}

/// Sort a socket failure consistently: nobody listening is `NoService`,
/// a silent peer is the timeout wording, and anything else carries the OS
/// error text as a transport error.
pub fn map_io(e: std::io::Error) -> ClientError {
    use std::io::ErrorKind;
    match e.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => ClientError::NoService,
        ErrorKind::TimedOut | ErrorKind::WouldBlock => {
            ClientError::Transport(super::TIMEOUT_WORDING.to_string())
        }
        ErrorKind::UnexpectedEof => ClientError::NoService,
        _ => ClientError::Transport(e.to_string()),
    }
}
