/* proto/socket/tests.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

use super::transport::{PathPlatform, SocketEnv, pipe_name_str, socket_path_from};
use super::*;
use std::path::PathBuf;

#[test]
fn frames_round_trip_and_eof_is_clean() {
    let mut buf: Vec<u8> = Vec::new();
    let frame = Frame::Request(Request::QuickAdd {
        project_id: "p1".into(),
        duration_ms: 900_000,
    });
    write_frame(&mut buf, &frame).unwrap();
    write_frame(&mut buf, &Frame::Changed(42)).unwrap();
    let mut reader = std::io::Cursor::new(buf);
    assert_eq!(read_frame(&mut reader).unwrap(), Some(frame));
    assert_eq!(read_frame(&mut reader).unwrap(), Some(Frame::Changed(42)));
    assert_eq!(read_frame(&mut reader).unwrap(), None);
}

#[test]
fn wire_v2_requests_and_responses_round_trip() {
    let reqs = [
        Request::WorkspaceState {
            since: Some(7),
            entry_limit: Some(200),
        },
        Request::ListEntries {
            search: Some("review".into()),
            offset: 10,
            limit: 50,
        },
    ];
    for req in reqs {
        let text = serde_json::to_string(&req).unwrap();
        assert_eq!(serde_json::from_str::<Request>(&text).unwrap(), req);
    }
    let unchanged = Response::Unchanged(7);
    let back: Response = serde_json::from_str(&serde_json::to_string(&unchanged).unwrap()).unwrap();
    assert_eq!(back.workspace_state().unwrap(), None);
    let page = EntriesPage {
        entries: vec![],
        total: 42,
    };
    let page_resp = Response::EntriesPage(page.clone());
    let back_page: Response =
        serde_json::from_str(&serde_json::to_string(&page_resp).unwrap()).unwrap();
    assert_eq!(back_page.entries_page().unwrap(), page);
}

#[cfg(unix)]
#[test]
fn version_mismatch_is_reported_on_api_version_skew() {
    use std::os::unix::net::UnixListener;
    let dir = std::env::temp_dir().join(format!("tt-sock-skew-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("s.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let server = std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        if let Ok(Some(Frame::Request(Request::ApiVersion))) = read_frame(&mut conn) {
            write_frame(&mut conn, &Frame::Reply(Ok(Response::ApiVersion(99)))).unwrap();
        }
    });
    let client = SocketClient::new(path);
    assert_eq!(
        client.verify_version(),
        Err(ClientError::VersionMismatch {
            name: "socket-v99".into()
        })
    );
    server.join().unwrap();
}

#[test]
fn source_requests_round_trip_through_json() {
    // The GUI source editor (#153) speaks these; a shape change
    // that breaks the round trip would break it at runtime.
    for request in [
        Request::AddSource {
            kind: "caldav".into(),
            locator: "https://cal.test/u/".into(),
            project_id: None,
            label: "Cal".into(),
        },
        Request::UpdateSource {
            id: "src-1".into(),
            kind: "caldav".into(),
            locator: "https://cal.test/u/".into(),
            project_id: Some("p1".into()),
            label: "Cal".into(),
        },
        Request::RemoveSource { id: "src-1".into() },
    ] {
        let text = serde_json::to_string(&request).unwrap();
        assert_eq!(serde_json::from_str::<Request>(&text).unwrap(), request);
    }
}

#[test]
fn an_oversized_frame_is_refused_before_allocating() {
    let mut buf = Vec::new();
    buf.extend_from_slice(&(MAX_FRAME_BYTES + 1).to_be_bytes());
    let mut reader = std::io::Cursor::new(buf);
    let err = read_frame(&mut reader).unwrap_err();
    assert!(err.to_string().contains("cap"), "{err}");
}

#[test]
fn socket_path_prefers_override_then_runtime_then_temp() {
    use std::ffi::OsStr;
    let tmp = std::path::Path::new("/tmp");
    let empty_env = SocketEnv {
        override_path: None,
        runtime_dir: None,
        local_app_data: None,
        uid: None,
        user: None,
        logname: None,
        home: None,
        username: None,
        userdomain: None,
        userprofile: None,
    };

    // Override wins everywhere when non-empty; empty override counts as unset.
    assert_eq!(
        socket_path_from(
            &SocketEnv {
                override_path: Some(OsStr::new("/x/s.sock")),
                runtime_dir: Some(OsStr::new("/run/user/1000")),
                local_app_data: Some(OsStr::new(r"C:\Users\sequ\AppData\Local")),
                ..empty_env
            },
            tmp,
            PathPlatform::Unix,
        ),
        PathBuf::from("/x/s.sock")
    );
    assert_eq!(
        socket_path_from(
            &SocketEnv {
                override_path: Some(OsStr::new("")),
                runtime_dir: Some(OsStr::new("/r")),
                ..empty_env
            },
            tmp,
            PathPlatform::Unix,
        ),
        PathBuf::from("/r/timetrack.sock")
    );

    // Unix: XDG_RUNTIME_DIR, then UID, then USER/LOGNAME/HOME, never shared "timetrack-user.sock".
    assert_eq!(
        socket_path_from(
            &SocketEnv {
                runtime_dir: Some(OsStr::new("/run/user/1000")),
                uid: Some(1000),
                ..empty_env
            },
            tmp,
            PathPlatform::Unix,
        ),
        PathBuf::from("/run/user/1000/timetrack.sock")
    );
    assert_eq!(
        socket_path_from(
            &SocketEnv {
                uid: Some(1000),
                user: Some(OsStr::new("sequ")),
                ..empty_env
            },
            tmp,
            PathPlatform::Unix,
        ),
        tmp.join("timetrack-uid-1000.sock")
    );
    assert_eq!(
        socket_path_from(
            &SocketEnv {
                user: Some(OsStr::new("alice")),
                ..empty_env
            },
            tmp,
            PathPlatform::Unix,
        ),
        tmp.join("timetrack-alice.sock")
    );
    assert_eq!(
        socket_path_from(
            &SocketEnv {
                logname: Some(OsStr::new("bob")),
                ..empty_env
            },
            tmp,
            PathPlatform::Unix,
        ),
        tmp.join("timetrack-bob.sock")
    );
    assert_eq!(
        socket_path_from(
            &SocketEnv {
                home: Some(OsStr::new("/home/sequ")),
                ..empty_env
            },
            tmp,
            PathPlatform::Unix,
        ),
        tmp.join("timetrack-sequ.sock")
    );
    let unix_bare = socket_path_from(&empty_env, tmp, PathPlatform::Unix);
    assert_ne!(unix_bare, tmp.join("timetrack-user.sock"));

    // Windows: LOCALAPPDATA, then USERDOMAIN+USERNAME / USERPROFILE, never shared "timetrack-user.sock".
    assert_eq!(
        socket_path_from(
            &SocketEnv {
                local_app_data: Some(OsStr::new(r"C:\Users\sequ\AppData\Local")),
                username: Some(OsStr::new("sequ")),
                ..empty_env
            },
            tmp,
            PathPlatform::Windows,
        ),
        PathBuf::from(r"C:\Users\sequ\AppData\Local")
            .join("timetrack")
            .join("timetrack.sock")
    );
    assert_eq!(
        socket_path_from(
            &SocketEnv {
                userdomain: Some(OsStr::new("CORP")),
                username: Some(OsStr::new("sequ")),
                ..empty_env
            },
            tmp,
            PathPlatform::Windows,
        ),
        tmp.join("timetrack-CORP-sequ.sock")
    );
    assert_eq!(
        socket_path_from(
            &SocketEnv {
                userprofile: Some(OsStr::new(r"C:\Users\Alice")),
                ..empty_env
            },
            tmp,
            PathPlatform::Windows,
        ),
        tmp.join("timetrack-Alice.sock")
    );
    let win_bare = socket_path_from(&empty_env, tmp, PathPlatform::Windows);
    assert_ne!(win_bare, tmp.join("timetrack-user.sock"));
}

#[test]
fn pipe_name_str_is_hashed_sanitized_and_unique_across_dirs() {
    let a = pipe_name_str(std::path::Path::new(
        r"C:\Users\alice\AppData\Local\timetrack\timetrack.sock",
    ))
    .unwrap();
    let b = pipe_name_str(std::path::Path::new(
        r"C:\Users\bob\AppData\Local\timetrack\timetrack.sock",
    ))
    .unwrap();
    assert_ne!(a, b);
    assert_eq!(
        a,
        pipe_name_str(std::path::Path::new(
            r"C:\Users\alice\AppData\Local\timetrack\timetrack.sock"
        ))
        .unwrap()
    );
    assert!(a.starts_with("timetrack-"), "{a}");
    assert!(a.ends_with("-timetrack.sock"), "{a}");

    let weird = pipe_name_str(std::path::Path::new("/tmp/dir/bad:name?.sock")).unwrap();
    assert!(weird.ends_with("-bad_name_.sock"), "{weird}");

    assert!(pipe_name_str(std::path::Path::new("")).is_err());
    assert!(pipe_name_str(std::path::Path::new("/")).is_err());
}

#[cfg(unix)]
#[test]
fn a_call_round_trips_against_a_one_shot_server() {
    use std::os::unix::net::UnixListener;
    let dir = std::env::temp_dir().join(format!("tt-sock-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("s.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let server = std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        match read_frame(&mut conn).unwrap() {
            Some(Frame::Request(Request::ApiVersion)) => {
                write_frame(
                    &mut conn,
                    &Frame::Reply(Ok(Response::ApiVersion(SOCKET_API_VERSION))),
                )
                .unwrap();
            }
            other => panic!("unexpected frame {other:?}"),
        }
    });
    let client = SocketClient::new(path.clone());
    assert!(client.probe(), "our revision must probe true");
    server.join().unwrap();

    // Nobody listens any more (listener dropped with the thread):
    // that is NoService, never a hang or a transport mystery.
    std::fs::remove_file(&path).unwrap();
    assert_eq!(
        client.call(Request::ApiVersion),
        Err(ClientError::NoService)
    );
    assert!(!client.probe());
}

#[cfg(unix)]
#[test]
fn wedged_peer_times_out_within_call_timeout() {
    use std::os::unix::net::UnixListener;
    let dir = std::env::temp_dir().join(format!("tt-sock-wedged-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("s.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        let (_conn, _) = listener.accept().unwrap();
        let _ = done_rx.recv_timeout(std::time::Duration::from_secs(2));
    });
    let client = SocketClient::new(path);
    let started = std::time::Instant::now();
    let err = client
        .call_with_timeout(Request::ApiVersion, std::time::Duration::from_millis(150))
        .unwrap_err();
    assert_eq!(
        err,
        ClientError::Transport(crate::TIMEOUT_WORDING.to_string())
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(1),
        "wedged peer should fail in under 1s, took {:?}",
        started.elapsed()
    );
    let _ = done_tx.send(());
    server.join().unwrap();
}
