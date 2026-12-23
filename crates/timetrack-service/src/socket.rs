/* service/socket.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! The local-socket server (REQUIREMENTS §16, ADR 0013).
//!
//! [`EntryService`] answers requests over the local socket, and a mutation
//! notifies all connected `Changed(revision)` socket subscribers via the
//! funnel.
//!
//! Socket ownership is the single-instance mechanism the bus name used
//! to be alone: serving starts by acquiring an exclusive OS file lock
//! on a sibling `.lock` file — `WouldBlock` means another service
//! already owns it and this process is a second copy, which has exited
//! harmlessly since the AppImage era. Once the lock is held, any stale
//! socket file left behind by a crash is safely replaced.

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

use timetrack_proto::ServiceError;
use timetrack_proto::socket::{
    ConnStream, Frame, Listener, Request, Response, SOCKET_API_VERSION, read_frame,
    set_read_timeout, socket_path, write_frame,
};

const MAX_CONCURRENT_REQUESTS: usize = 32;
const MAX_SUBSCRIBERS: usize = 64;

struct PermitPool {
    max: usize,
    active: Mutex<usize>,
    available: Condvar,
}

struct Permit {
    pool: Arc<PermitPool>,
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut active = self.pool.active.lock().unwrap_or_else(|e| e.into_inner());
        *active = active.saturating_sub(1);
        self.pool.available.notify_one();
    }
}

impl PermitPool {
    fn new(max: usize) -> Arc<Self> {
        Arc::new(Self {
            max,
            active: Mutex::new(0),
            available: Condvar::new(),
        })
    }

    fn acquire(self: &Arc<Self>) -> Permit {
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        while *active >= self.max {
            active = self
                .available
                .wait(active)
                .unwrap_or_else(|e| e.into_inner());
        }
        *active += 1;
        Permit {
            pool: Arc::clone(self),
        }
    }

    fn try_acquire(self: &Arc<Self>) -> Option<Permit> {
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if *active >= self.max {
            return None;
        }
        *active += 1;
        Some(Permit {
            pool: Arc::clone(self),
        })
    }
}

use crate::interface::EntryService;

/// How binding the service socket went.
pub enum ServeOutcome {
    /// Listening; connections are served on background threads.
    Listening(PathBuf),
    /// A live service already owns the socket: this process is a
    /// second copy and should exit quietly.
    AlreadyRunning,
}

/// Dispatch one request onto the service. `SubscribeChanged` never
/// reaches here (the connection handler keeps that connection open).
fn dispatch(service: &EntryService, request: Request) -> Result<Response, ServiceError> {
    Ok(match request {
        Request::ApiVersion => Response::ApiVersion(SOCKET_API_VERSION),
        Request::Snapshot => Response::Snapshot(Box::new(service.snapshot())),
        Request::WorkspaceState { since, entry_limit } => {
            match service.workspace_state(since, entry_limit)? {
                Some(state) => Response::WorkspaceState(Box::new(state)),
                None => Response::Unchanged(since.unwrap_or(1)),
            }
        }
        Request::ListEntries {
            search,
            offset,
            limit,
        } => Response::EntriesPage(service.list_entries(search.as_deref(), offset, limit)),
        Request::SubscribeChanged => Response::Subscribed,
        Request::Add {
            project_id,
            description,
            started_at,
            ended_at,
        } => Response::Entry(Box::new(service.add(
            &project_id,
            &description,
            started_at,
            ended_at,
        )?)),
        Request::AddDuration {
            project_id,
            description,
            duration_ms,
        } => Response::Entry(Box::new(service.add_duration(
            &project_id,
            &description,
            duration_ms,
        )?)),
        Request::AddDurationEnding {
            project_id,
            description,
            duration_ms,
            ended_at,
        } => Response::Entry(Box::new(service.add_duration_ending(
            &project_id,
            &description,
            duration_ms,
            ended_at,
        )?)),
        Request::QuickAdd {
            project_id,
            duration_ms,
        } => Response::Entry(Box::new(service.quick_add(&project_id, duration_ms)?)),
        Request::SetTimes {
            id,
            started_at,
            ended_at,
        } => Response::Entry(Box::new(service.set_times(&id, started_at, ended_at)?)),
        Request::SetText { id, description } => {
            Response::Entry(Box::new(service.set_text(&id, &description)?))
        }
        Request::SetProject { id, project_id } => {
            Response::Entry(Box::new(service.set_project(&id, &project_id)?))
        }
        Request::UndoQuickAdd { id } => {
            service.undo_quick_add(&id)?;
            Response::Unit
        }
        Request::DeleteEntry { id } => {
            service.delete_entry(&id)?;
            Response::Unit
        }
        Request::Split { id, at_ms } => {
            let (a, b) = service.split(&id, at_ms)?;
            Response::EntryPair(Box::new(a), Box::new(b))
        }
        Request::Merge { ids } => Response::Entry(Box::new(service.merge(&ids)?)),
        Request::AddProject { name } => Response::Project(Box::new(service.add_project(&name)?)),
        Request::UpdateProject { id, name, colour } => {
            Response::Project(Box::new(service.update_project(&id, &name, colour)?))
        }
        Request::SetArchived { id, archived } => {
            Response::Project(Box::new(service.set_archived(&id, archived)?))
        }
        Request::DeleteProject { id } => {
            service.delete_project(&id)?;
            Response::Unit
        }
        Request::ExportCsv { scope } => Response::Csv(service.export_csv(&scope)?),
        Request::ExportCsvAt { scope, anchor_ms } => {
            Response::Csv(service.export_csv_at(&scope, anchor_ms)?)
        }
        Request::ExportCsvRange { from_ms, to_ms } => {
            Response::Csv(service.export_csv_range(from_ms, to_ms)?)
        }
        Request::AddSource {
            kind,
            locator,
            project_id,
            label,
        } => Response::Source(Box::new(service.add_source(
            &kind,
            &locator,
            project_id.as_deref(),
            &label,
        )?)),
        Request::UpdateSource {
            id,
            kind,
            locator,
            project_id,
            label,
        } => Response::Source(Box::new(service.update_source(
            &id,
            &kind,
            &locator,
            project_id.as_deref(),
            &label,
        )?)),
        Request::ListSources => Response::Sources(service.sources()?),
        Request::RefreshSource { id } => Response::Refresh(service.refresh_source(id.as_deref())?),
        Request::ListSuggestions => Response::Suggestions(service.suggestions()?),
        Request::ConfirmSuggestion { id, project_id } => Response::Entry(Box::new(
            service.confirm_suggestion(&id, project_id.as_deref())?,
        )),
        Request::DismissSuggestion { id } => {
            service.dismiss_suggestion(&id)?;
            Response::Unit
        }
        Request::SetSourceCredential {
            id,
            username,
            secret,
        } => Response::Source(Box::new(service.set_source_credential(
            &id,
            &username,
            secret.expose(),
        )?)),
        Request::RemoveSourceCredential { id } => {
            Response::Source(Box::new(service.remove_source_credential(&id)?))
        }
        Request::RemoveSource { id } => {
            service.remove_source(&id)?;
            Response::Unit
        }
        Request::DiscoverCaldav {
            endpoint,
            source_id,
        } => Response::CaldavCollections(service.discover_caldav(&endpoint, source_id.as_deref())?),
        Request::SetNote { id, note } => {
            Response::Entry(Box::new(service.set_note(&id, note.as_deref())?))
        }
        Request::SyncEnable {
            folder,
            pairing_code,
        } => Response::SyncEnable(Box::new(
            service.sync_enable(&folder, pairing_code.as_deref())?,
        )),
        Request::SyncStatus => Response::SyncStatus(Box::new(service.sync_status()?)),
        Request::SyncNow => Response::SyncNow(Box::new(service.sync_now()?)),
        Request::SyncUnpair { delete_file } => {
            service.sync_unpair(delete_file)?;
            Response::Unit
        }
        Request::SyncShowCode => Response::SyncCode(service.sync_show_code()?),
        Request::SyncRotateKey => Response::SyncCode(service.sync_rotate_key()?),
        Request::SyncConflicts { include_restored } => {
            Response::SyncConflicts(service.sync_conflicts(include_restored)?)
        }
        Request::SyncRestoreConflict { id } => {
            service.sync_restore_conflict(&id)?;
            Response::Unit
        }
        Request::SyncRepair => Response::SyncNow(Box::new(service.sync_repair()?)),
    })
}

fn handle_conn(
    mut stream: ConnStream,
    service: Arc<EntryService>,
    request_permit: Permit,
    subscriber_pool: Arc<PermitPool>,
) {
    set_read_timeout(&stream, Some(timetrack_proto::CALL_TIMEOUT));
    let first = match read_frame(&mut stream) {
        Ok(Some(Frame::Request(request))) => request,
        _ => return,
    };
    if first == Request::SubscribeChanged {
        let Some(_sub_permit) = subscriber_pool.try_acquire() else {
            let _ = write_frame(
                &mut stream,
                &Frame::Reply(Err(ServiceError::Other(
                    "too many active subscribers".into(),
                ))),
            );
            return;
        };
        let rx = service.subscribe_changed();
        if write_frame(&mut stream, &Frame::Reply(Ok(Response::Subscribed))).is_err() {
            return;
        }
        // Release the request-worker slot now that this connection is a
        // long-lived subscriber bounded by `subscriber_pool`.
        drop(request_permit);
        set_read_timeout(&stream, None);
        // One Changed frame per notification until the write fails
        // (the subscriber left) or the service drops the sender side.
        while let Ok(rev) = rx.recv() {
            if write_frame(&mut stream, &Frame::Changed(rev)).is_err() {
                return;
            }
        }
        return;
    }
    let reply = Frame::Reply(dispatch(&service, first));
    let _ = write_frame(&mut stream, &reply);
}

fn lock_path_for(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| std::ffi::OsString::from("timetrack.sock"));
    name.push(".lock");
    path.with_file_name(name)
}

/// Bind the default service socket and serve it on background threads.
/// See the module docs for single-instance lock ownership rules.
pub fn serve(service: Arc<EntryService>) -> anyhow::Result<ServeOutcome> {
    serve_at(service, socket_path())
}

/// [`serve`] at an explicit path (test rigs name their own so no test can
/// reach a real user service).
pub fn serve_at(service: Arc<EntryService>, path: PathBuf) -> anyhow::Result<ServeOutcome> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let lock_path = lock_path_for(&path);
    let lock_file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)?;
    match lock_file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Ok(ServeOutcome::AlreadyRunning),
        Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
    }
    // We exclusively hold the lock: a leftover socket file is stale by
    // definition here (on Windows the path is only a pipe *name*, so
    // this is a no-op there and the bind itself refuses a live owner).
    #[cfg(unix)]
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    let listener = Listener::bind(&path)?;
    let request_pool = PermitPool::new(MAX_CONCURRENT_REQUESTS);
    let subscriber_pool = PermitPool::new(MAX_SUBSCRIBERS);
    std::thread::spawn(move || {
        let _lock = lock_file;
        loop {
            let permit = request_pool.acquire();
            match listener.accept() {
                Ok(stream) => {
                    let service = Arc::clone(&service);
                    let subscriber_pool = Arc::clone(&subscriber_pool);
                    std::thread::spawn(move || {
                        handle_conn(stream, service, permit, subscriber_pool);
                    });
                }
                Err(e) => eprintln!("timetrack-service: socket accept failed ({e})"),
            }
        }
    });
    Ok(ServeOutcome::Listening(path))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use timetrack_proto::socket::SocketClient;
    use timetrack_store::SqliteStore;

    fn service_at(name: &str) -> (Arc<EntryService>, PathBuf) {
        let dir = std::env::temp_dir().join(format!("tt-sock-svc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let svc =
            EntryService::new(SqliteStore::open_at(&dir.join("store.json")).unwrap()).unwrap();
        (Arc::new(svc), dir)
    }

    #[test]
    fn socket_round_trip_and_changed_subscription() {
        let (svc, dir) = service_at("rt");
        let path = dir.join("s.sock");
        match serve_at(Arc::clone(&svc), path.clone()).unwrap() {
            ServeOutcome::Listening(p) => assert_eq!(p, path),
            ServeOutcome::AlreadyRunning => panic!("a fresh socket must not read as owned"),
        }
        let client = SocketClient::new(path.clone());
        let snap = client.call(Request::Snapshot).unwrap().snapshot().unwrap();
        assert_eq!(snap.projects.len(), 1, "the seed is served over socket");
        let project = snap.projects[0].id.clone();

        // Subscribe first, then mutate over a separate call connection:
        // the subscription must see the change, carrying the new revision.
        let changed = svc.subscribe_changed();
        let stream = client.subscribe_changed_channel().unwrap();
        let entry = client
            .call(Request::QuickAdd {
                project_id: project,
                duration_ms: 900_000,
            })
            .unwrap()
            .entry()
            .unwrap();
        assert_eq!(entry.duration_ms(), 900_000);
        let rev = changed
            .try_recv()
            .expect("a socket mutation notifies subscribers");
        assert!(rev > snap.revision);
        assert_eq!(
            stream
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap(),
            rev,
            "the wire Changed frame carries the matching revision"
        );

        let snap = client.call(Request::Snapshot).unwrap().snapshot().unwrap();
        assert_eq!(snap.entries.len(), 1);
        assert_eq!(snap.revision, rev);
        assert_eq!(snap.week.total_ms, 900_000);

        // A second service over the same socket is a second copy.
        match serve_at(Arc::clone(&svc), path).unwrap() {
            ServeOutcome::AlreadyRunning => {}
            ServeOutcome::Listening(_) => panic!("the owned socket must refuse a second server"),
        }
    }

    #[test]
    fn ics_source_refresh_confirm_round_trip() {
        // §19 end to end at the service seam: register a file source,
        // refresh (fetch+parse+store, creating nothing), confirm one
        // suggestion into an External entry, dismiss the other.
        let (svc, dir) = service_at("ics");
        let cal = dir.join("cal.ics");
        // Refresh only suggests near-term items (§19), so the fixture's
        // events sit an hour either side of *now*, not a fixed date
        // that ages out of the window.
        let basic = |ms: i64| {
            timetrack_core::format_local_iso8601(ms, &timetrack_core::Tz::utc())
                .replace(['-', ':'], "")
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let (s1, e1) = (basic(now - 1_800_000), basic(now + 1_800_000));
        let (s2, e2) = (basic(now + 3_600_000), basic(now + 5_400_000));
        std::fs::write(
            &cal,
            format!(
                "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:ev1\nSUMMARY:Design review\nDTSTART:{s1}Z\nDTEND:{e1}Z\nEND:VEVENT\nBEGIN:VEVENT\nUID:ev2\nSUMMARY:Skip me\nDTSTART:{s2}Z\nDTEND:{e2}Z\nEND:VEVENT\nEND:VCALENDAR\n"
            ),
        )
        .unwrap();
        let path = dir.join("s.sock");
        let _ = serve_at(Arc::clone(&svc), path.clone()).unwrap();
        let client = SocketClient::new(path);
        let src = client
            .call(Request::AddSource {
                kind: "ics_file".into(),
                locator: cal.display().to_string(),
                project_id: None,
                label: String::new(),
            })
            .unwrap()
            .source()
            .unwrap();
        assert_eq!(src.label, "cal.ics");
        let tally = client
            .call(Request::RefreshSource { id: None })
            .unwrap()
            .refresh()
            .unwrap();
        assert_eq!((tally.fetched, tally.inserted, tally.skipped), (2, 2, 0));
        // A second refresh inserts nothing new.
        let tally = client
            .call(Request::RefreshSource { id: None })
            .unwrap()
            .refresh()
            .unwrap();
        assert_eq!(tally.inserted, 0);
        // Fetching created no entries.
        assert!(svc.snapshot().entries.is_empty());

        let pending = client
            .call(Request::ListSuggestions)
            .unwrap()
            .suggestions()
            .unwrap();
        assert_eq!(pending.len(), 2);
        let entry = client
            .call(Request::ConfirmSuggestion {
                id: pending[0].id.clone(),
                project_id: None,
            })
            .unwrap()
            .entry()
            .unwrap();
        assert_eq!(entry.description, "Design review");
        assert_eq!(entry.source, timetrack_proto::EntrySource::External);
        assert_eq!(svc.snapshot().entries.len(), 1);
        // Confirming again refuses instead of double-creating.
        assert!(
            client
                .call(Request::ConfirmSuggestion {
                    id: pending[0].id.clone(),
                    project_id: None,
                })
                .is_err()
        );
        client
            .call(Request::DismissSuggestion {
                id: pending[1].id.clone(),
            })
            .unwrap()
            .unit()
            .unwrap();
        assert!(
            client
                .call(Request::ListSuggestions)
                .unwrap()
                .suggestions()
                .unwrap()
                .is_empty()
        );
        // Notes ride the same socket surface (import restoration).
        let noted = client
            .call(Request::SetNote {
                id: entry.id.clone(),
                note: Some("from calendar".into()),
            })
            .unwrap()
            .entry()
            .unwrap();
        assert_eq!(noted.note.as_deref(), Some("from calendar"));
    }

    #[test]
    fn ics_skip_reasons_reach_the_client_over_the_socket() {
        let (svc, dir) = service_at("ics-skip-reasons");
        let basic = |ms: i64| {
            timetrack_core::format_local_iso8601(ms, &timetrack_core::Tz::utc())
                .replace(['-', ':'], "")
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let (s1, e1) = (basic(now - 1_800_000), basic(now + 1_800_000));

        // Source 1: one good item plus three distinct skips (unsupported
        // RRULE part with an escape byte in its title, missing UID, all-day).
        let cal1 = dir.join("mixed.ics");
        let cal1_text = format!(
            "BEGIN:VCALENDAR\n\
             BEGIN:VEVENT\nUID:ok-1\nSUMMARY:Real meeting\nDTSTART:{s1}Z\nDTEND:{e1}Z\nEND:VEVENT\n\
             BEGIN:VEVENT\nUID:bad-rrule\nSUMMARY:Yearly{esc}[31m review\nDTSTART:{s1}Z\nDTEND:{e1}Z\nRRULE:FREQ=YEARLY;BYWEEKNO=20\nEND:VEVENT\n\
             BEGIN:VEVENT\nSUMMARY:No UID event\nDTSTART:{s1}Z\nDTEND:{e1}Z\nEND:VEVENT\n\
             BEGIN:VEVENT\nUID:allday-1\nSUMMARY:Company holiday\nDTSTART;VALUE=DATE:20260106\nEND:VEVENT\n\
             END:VCALENDAR\n",
            esc = '\u{1b}',
        );
        std::fs::write(&cal1, cal1_text).unwrap();

        // Source 2: 25 more skipped items, so the aggregate RefreshView
        // stays capped at MAX_SKIP_REASONS while skipped stays exact.
        let cal2 = dir.join("many-bad.ics");
        let mut body = String::from("BEGIN:VCALENDAR\n");
        for i in 0..25 {
            body.push_str(&format!(
                "BEGIN:VEVENT\nUID:bad-{i}\nSUMMARY:Broken {i}\nDTSTART:{s1}Z\nDTEND:{e1}Z\nRRULE:FREQ=HOURLY\nEND:VEVENT\n"
            ));
        }
        body.push_str("END:VCALENDAR\n");
        std::fs::write(&cal2, body).unwrap();

        let path = dir.join("skip.sock");
        let _ = serve_at(Arc::clone(&svc), path.clone()).unwrap();
        let client = SocketClient::new(path);
        for cal in [&cal1, &cal2] {
            client
                .call(Request::AddSource {
                    kind: "ics_file".into(),
                    locator: cal.display().to_string(),
                    project_id: None,
                    label: String::new(),
                })
                .unwrap()
                .source()
                .unwrap();
        }

        // Refresh just source 1: exact counts and specific reasons.
        let first_id = client
            .call(Request::ListSources)
            .unwrap()
            .sources()
            .unwrap()
            .into_iter()
            .find(|s| s.locator.ends_with("mixed.ics"))
            .unwrap()
            .id;
        let tally = client
            .call(Request::RefreshSource { id: Some(first_id) })
            .unwrap()
            .refresh()
            .unwrap();
        assert_eq!((tally.fetched, tally.inserted, tally.skipped), (1, 1, 3));
        assert_eq!(tally.skip_reasons.len(), 3);
        assert!(
            tally
                .skip_reasons
                .iter()
                .any(|r| r.contains("Yearly") && r.contains("BYWEEKNO")),
            "{tally:?}"
        );
        assert!(
            tally
                .skip_reasons
                .iter()
                .any(|r| r.contains("No UID event") && r.contains("missing UID")),
            "{tally:?}"
        );
        assert!(
            tally
                .skip_reasons
                .iter()
                .any(|r| r.contains("Company holiday") && r.contains("all-day")),
            "{tally:?}"
        );

        // Refreshing both sources aggregates and bounds reasons overall.
        let all = client
            .call(Request::RefreshSource { id: None })
            .unwrap()
            .refresh()
            .unwrap();
        assert_eq!(
            (all.fetched, all.inserted, all.skipped),
            (1, 0, 28),
            "{all:?}"
        );
        assert_eq!(all.skip_reasons.len(), timetrack_core::MAX_SKIP_REASONS);
        for reason in all.skip_reasons.iter().chain(tally.skip_reasons.iter()) {
            assert!(!reason.is_empty());
            assert!(
                !reason.chars().any(char::is_control),
                "control char in {reason:?}"
            );
        }
    }

    #[test]
    fn credential_ops_round_trip_over_the_socket() {
        use crate::credentials::FakeCredentialStore;
        use std::sync::Arc;

        let dir = std::env::temp_dir().join(format!("tt-sock-svc-cred-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fake = Arc::new(FakeCredentialStore::new());
        let svc = Arc::new(
            EntryService::new_with_credentials(
                SqliteStore::open_at(&dir.join("store.json")).unwrap(),
                fake.clone(),
            )
            .unwrap(),
        );
        let path = dir.join("s.sock");
        let _ = serve_at(Arc::clone(&svc), path.clone()).unwrap();
        let client = SocketClient::new(path);
        let src = client
            .call(Request::AddSource {
                kind: "caldav".into(),
                locator: "https://cal.test/u/".into(),
                project_id: None,
                label: "Cal".into(),
            })
            .unwrap()
            .source()
            .unwrap();
        assert!(!src.has_credential);
        // The secret crosses the socket inside SecretString; the reply
        // carries only the reference state, never the secret.
        let set = client
            .call(Request::SetSourceCredential {
                id: src.id.clone(),
                username: "alice".into(),
                secret: timetrack_proto::SecretString::new("s3cr3t"),
            })
            .unwrap()
            .source()
            .unwrap();
        assert!(set.has_credential);
        assert_eq!(set.username.as_deref(), Some("alice"));
        let listed = client
            .call(Request::ListSources)
            .unwrap()
            .sources()
            .unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].has_credential);
        let cleared = client
            .call(Request::RemoveSourceCredential { id: src.id.clone() })
            .unwrap()
            .source()
            .unwrap();
        assert!(!cleared.has_credential);
        client
            .call(Request::RemoveSource { id: src.id.clone() })
            .unwrap()
            .unit()
            .unwrap();
        assert!(
            client
                .call(Request::ListSources)
                .unwrap()
                .sources()
                .unwrap()
                .is_empty()
        );
        assert!(
            client.call(Request::RemoveSource { id: src.id }).is_err(),
            "removing twice refuses"
        );
    }

    #[test]
    fn source_update_and_remove_round_trip_and_notify() {
        // #153 at the socket seam: edit a source over the wire, watch
        // the subscription fire for add/edit/remove, and see refusals
        // come back typed with no signal.
        let (svc, dir) = service_at("src-update");
        let path = dir.join("s.sock");
        let _ = serve_at(Arc::clone(&svc), path.clone()).unwrap();
        let client = SocketClient::new(path);
        let changed = svc.subscribe_changed();
        let src = client
            .call(Request::AddSource {
                kind: "ics_file".into(),
                locator: "/tmp/a.ics".into(),
                project_id: None,
                label: String::new(),
            })
            .unwrap()
            .source()
            .unwrap();
        assert_eq!(src.label, "a.ics");
        let r1 = changed.try_recv().expect("a registration notifies");
        let second = client
            .call(Request::AddSource {
                kind: "ics_file".into(),
                locator: "/tmp/b.ics".into(),
                project_id: None,
                label: "B".into(),
            })
            .unwrap()
            .source()
            .unwrap();
        let r2 = changed.try_recv().expect("second registration notifies");
        assert!(r2 > r1);

        let updated = client
            .call(Request::UpdateSource {
                id: src.id.clone(),
                kind: "ics_file".into(),
                locator: "/tmp/a.ics".into(),
                project_id: None,
                label: "A".into(),
            })
            .unwrap()
            .source()
            .unwrap();
        assert_eq!(updated.label, "A");
        let r3 = changed.try_recv().expect("an edit notifies");
        assert!(r3 > r2);

        let err = client
            .call(Request::UpdateSource {
                id: src.id.clone(),
                kind: "ics_file".into(),
                locator: second.locator.clone(),
                project_id: None,
                label: "A".into(),
            })
            .unwrap_err();
        assert!(
            matches!(
                err,
                timetrack_proto::ClientError::Service(timetrack_proto::ServiceError::Other(_))
            ),
            "a duplicate edit refuses typed: {err:?}"
        );
        assert!(changed.try_recv().is_err(), "refusals notify nothing");

        client
            .call(Request::RemoveSource { id: src.id.clone() })
            .unwrap()
            .unit()
            .unwrap();
        let r4 = changed.try_recv().expect("a removal notifies");
        assert!(r4 > r3);
        let listed = client
            .call(Request::ListSources)
            .unwrap()
            .sources()
            .unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, second.id);
    }

    #[test]
    fn socket_refusals_come_back_typed() {
        let (svc, dir) = service_at("typed");
        let path = dir.join("s.sock");
        let _ = serve_at(Arc::clone(&svc), path.clone()).unwrap();
        let client = SocketClient::new(path);
        let err = client
            .call(Request::ExportCsv {
                scope: "bogus".into(),
            })
            .unwrap_err();
        assert!(
            matches!(
                err,
                timetrack_proto::ClientError::Service(
                    timetrack_proto::ServiceError::UnknownExportScope(_)
                )
            ),
            "refusals keep their type over the socket: {err:?}"
        );
    }

    #[test]
    fn a_stale_socket_file_is_replaced() {
        let (svc, dir) = service_at("stale");
        let path = dir.join("s.sock");
        std::fs::write(&path, "not a socket").unwrap();
        match serve_at(svc, path.clone()).unwrap() {
            ServeOutcome::Listening(_) => {}
            ServeOutcome::AlreadyRunning => panic!("an unanswered file is stale, not owned"),
        }
        assert!(SocketClient::new(path).probe());
    }

    #[test]
    fn concurrent_serve_at_allows_only_one_owner() {
        let (svc, dir) = service_at("concurrent");
        let path = dir.join("s.sock");
        let barrier = Arc::new(std::sync::Barrier::new(8));
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let svc = Arc::clone(&svc);
                let path = path.clone();
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    matches!(serve_at(svc, path).unwrap(), ServeOutcome::Listening(_))
                })
            })
            .collect();
        let outcomes: Vec<bool> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let listening = outcomes.iter().filter(|&&won| won).count();
        let already_running = outcomes.iter().filter(|&&won| !won).count();
        assert_eq!(listening, 1, "exactly one caller may win the lock");
        assert_eq!(
            already_running, 7,
            "the other 7 callers must report AlreadyRunning"
        );
        let snap = SocketClient::new(path)
            .call(Request::Snapshot)
            .unwrap()
            .snapshot()
            .unwrap();
        assert_eq!(snap.projects.len(), 1);
    }

    #[test]
    fn permit_pool_bounds_and_releases_slots() {
        let pool = PermitPool::new(2);
        let p1 = pool.try_acquire().unwrap();
        let p2 = pool.try_acquire().unwrap();
        assert!(pool.try_acquire().is_none(), "cap must reject 3rd");
        drop(p1);
        let p3 = pool.try_acquire().unwrap();
        drop((p2, p3));
        assert!(pool.try_acquire().is_some());
    }

    #[test]
    fn workspace_state_and_list_entries_round_trip_over_socket() {
        let (svc, dir) = service_at("ws-list");
        let path = dir.join("s.sock");
        let _ = serve_at(Arc::clone(&svc), path.clone()).unwrap();
        let client = SocketClient::new(path);

        let initial = client
            .call(Request::WorkspaceState {
                since: None,
                entry_limit: None,
            })
            .unwrap()
            .workspace_state()
            .unwrap()
            .expect("since=None returns full state");
        let rev = initial.snapshot.revision;

        // Matching revision returns Response::Unchanged(rev).
        let reply = client
            .call(Request::WorkspaceState {
                since: Some(rev),
                entry_limit: None,
            })
            .unwrap();
        assert_eq!(reply, Response::Unchanged(rev));

        let project_id = initial.snapshot.projects[0].id.clone();
        client
            .call(Request::Add {
                project_id: project_id.clone(),
                description: "needle first".into(),
                started_at: 10_000,
                ended_at: 20_000,
            })
            .unwrap();
        client
            .call(Request::Add {
                project_id: project_id.clone(),
                description: "other item".into(),
                started_at: 30_000,
                ended_at: 40_000,
            })
            .unwrap();
        client
            .call(Request::Add {
                project_id,
                description: "NEEDLE second".into(),
                started_at: 50_000,
                ended_at: 60_000,
            })
            .unwrap();

        let updated = client
            .call(Request::WorkspaceState {
                since: Some(rev),
                entry_limit: None,
            })
            .unwrap()
            .workspace_state()
            .unwrap()
            .expect("stale revision returns fresh state");
        assert!(updated.snapshot.revision > rev);
        assert_eq!(updated.snapshot.total_entries, 3);

        let page = client
            .call(Request::ListEntries {
                search: Some("needle".into()),
                offset: 1,
                limit: 1,
            })
            .unwrap()
            .entries_page()
            .unwrap();
        assert_eq!(page.total, 2);
        assert_eq!(page.entries.len(), 1);
        assert_eq!(page.entries[0].description, "needle first");
    }
}
