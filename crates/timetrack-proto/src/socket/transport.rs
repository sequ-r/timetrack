/* proto/socket/transport.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! OS-specific socket paths, Windows pipe naming/ACLs, client RPC,
//! listener wrapper, and sibling auto-spawn.

use std::path::PathBuf;

use super::{
    Frame, NO_AUTOSPAWN_ENV, ReadOutcome, Request, Response, SOCKET_API_VERSION, SOCKET_ENV,
    map_io, read_frame, read_frame_outcome, write_frame,
};
use crate::{CALL_TIMEOUT, ClientError};

/// The socket both sides use, derived one way (see module docs).
pub fn socket_path() -> PathBuf {
    #[cfg(target_os = "linux")]
    let uid = {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata("/proc/self").ok().map(|m| m.uid())
    };
    #[cfg(not(target_os = "linux"))]
    let uid = None;

    let override_path = std::env::var_os(SOCKET_ENV);
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR");
    let local_app_data = std::env::var_os("LOCALAPPDATA");
    let user = std::env::var_os("USER");
    let logname = std::env::var_os("LOGNAME");
    let home = std::env::var_os("HOME");
    let username = std::env::var_os("USERNAME");
    let userdomain = std::env::var_os("USERDOMAIN");
    let userprofile = std::env::var_os("USERPROFILE");

    let env = SocketEnv {
        override_path: override_path.as_deref(),
        runtime_dir: runtime_dir.as_deref(),
        local_app_data: local_app_data.as_deref(),
        uid,
        user: user.as_deref(),
        logname: logname.as_deref(),
        home: home.as_deref(),
        username: username.as_deref(),
        userdomain: userdomain.as_deref(),
        userprofile: userprofile.as_deref(),
    };
    let platform = if cfg!(windows) {
        PathPlatform::Windows
    } else {
        PathPlatform::Unix
    };
    socket_path_from(&env, &std::env::temp_dir(), platform)
}

#[derive(Clone, Copy)]
pub(super) enum PathPlatform {
    Unix,
    Windows,
}

pub(super) struct SocketEnv<'a> {
    pub(super) override_path: Option<&'a std::ffi::OsStr>,
    pub(super) runtime_dir: Option<&'a std::ffi::OsStr>,
    pub(super) local_app_data: Option<&'a std::ffi::OsStr>,
    pub(super) uid: Option<u32>,
    pub(super) user: Option<&'a std::ffi::OsStr>,
    pub(super) logname: Option<&'a std::ffi::OsStr>,
    pub(super) home: Option<&'a std::ffi::OsStr>,
    pub(super) username: Option<&'a std::ffi::OsStr>,
    pub(super) userdomain: Option<&'a std::ffi::OsStr>,
    pub(super) userprofile: Option<&'a std::ffi::OsStr>,
}

pub(super) fn sanitize_component(s: &str) -> Option<String> {
    let cleaned: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.chars().take(64).collect())
    }
}

fn sanitize_os(val: Option<&std::ffi::OsStr>) -> Option<String> {
    val.filter(|s| !s.is_empty())
        .and_then(|s| sanitize_component(&s.to_string_lossy()))
}

fn basename_key(val: Option<&std::ffi::OsStr>) -> Option<String> {
    let raw = val.filter(|s| !s.is_empty())?.to_string_lossy();
    let base = raw
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty() && !s.ends_with(':'))?;
    sanitize_component(base)
}

pub(super) fn socket_path_from(
    env: &SocketEnv<'_>,
    temp_dir: &std::path::Path,
    platform: PathPlatform,
) -> PathBuf {
    if let Some(p) = env.override_path.filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    match platform {
        PathPlatform::Unix => {
            if let Some(dir) = env.runtime_dir.filter(|p| !p.is_empty()) {
                return PathBuf::from(dir).join("timetrack.sock");
            }
            // No runtime dir (a bare SSH shell, a test): key the temp path
            // by OS UID or user identity so two accounts never collide.
            let key = env
                .uid
                .map(|id| format!("uid-{id}"))
                .or_else(|| sanitize_os(env.user))
                .or_else(|| sanitize_os(env.logname))
                .or_else(|| basename_key(env.home))
                .unwrap_or_else(|| format!("pid-{}", std::process::id()));
            temp_dir.join(format!("timetrack-{key}.sock"))
        }
        PathPlatform::Windows => {
            if let Some(dir) = env.local_app_data.filter(|p| !p.is_empty()) {
                return PathBuf::from(dir).join("timetrack").join("timetrack.sock");
            }
            let user_key = match (sanitize_os(env.userdomain), sanitize_os(env.username)) {
                (Some(dom), Some(user)) => Some(format!("{dom}-{user}")),
                (None, Some(user)) => Some(user),
                (_, None) => None,
            };
            let key = user_key
                .or_else(|| basename_key(env.userprofile))
                .or_else(|| sanitize_os(env.userdomain))
                .or_else(|| basename_key(env.home))
                .unwrap_or_else(|| format!("pid-{}", std::process::id()));
            temp_dir.join(format!("timetrack-{key}.sock"))
        }
    }
}

/// A client for the socket transport: one connection per call (see the
/// module docs). Cheap to clone — it is only a path.
#[derive(Debug, Clone)]
pub struct SocketClient {
    path: PathBuf,
}

impl SocketClient {
    pub fn new(path: PathBuf) -> Self {
        SocketClient { path }
    }

    pub fn at_default_path() -> Self {
        SocketClient::new(socket_path())
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// Whether a TimeTrack service of our revision answers on this
    /// socket. Any failure is "no", never an error: probing decides a
    /// fallback. The probe's timeout is short: a wedged listener must not
    /// stall every client's connect for the full call timeout.
    pub fn probe(&self) -> bool {
        matches!(
            self.call_with_timeout(Request::ApiVersion, std::time::Duration::from_millis(500)),
            Ok(Response::ApiVersion(SOCKET_API_VERSION))
        )
    }

    /// Verify that the listening service speaks [`SOCKET_API_VERSION`],
    /// turning a protocol skew reply into [`ClientError::VersionMismatch`].
    pub fn verify_version(&self) -> Result<(), ClientError> {
        match self.call_with_timeout(Request::ApiVersion, CALL_TIMEOUT)? {
            Response::ApiVersion(SOCKET_API_VERSION) => Ok(()),
            Response::ApiVersion(other) => Err(ClientError::VersionMismatch {
                name: format!("socket-v{other}"),
            }),
            other => Err(ClientError::VersionMismatch {
                name: format!("unexpected-api-version-reply:{other:?}"),
            }),
        }
    }

    /// One call: connect, send, read the reply, close. Runs synchronously
    /// on the caller's thread with [`CALL_TIMEOUT`] enforced on every
    /// platform (socket timeouts on Unix, bounded worker wait elsewhere).
    pub fn call(&self, request: Request) -> Result<Response, ClientError> {
        self.call_with_timeout(request, CALL_TIMEOUT)
    }

    pub(super) fn call_with_timeout(
        &self,
        request: Request,
        timeout: std::time::Duration,
    ) -> Result<Response, ClientError> {
        #[cfg(unix)]
        {
            self.call_blocking(request, timeout)
        }
        #[cfg(not(unix))]
        {
            let client = self.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let res = client.call_blocking(request, timeout);
                let _ = tx.send(res);
            });
            match rx.recv_timeout(timeout) {
                Ok(res) => res,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    Err(ClientError::Transport(crate::TIMEOUT_WORDING.to_string()))
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(ClientError::NoService),
            }
        }
    }

    fn call_blocking(
        &self,
        request: Request,
        timeout: std::time::Duration,
    ) -> Result<Response, ClientError> {
        let is_version_probe = matches!(request, Request::ApiVersion);
        let mut stream = self.connect(timeout)?;
        write_frame(&mut stream, &Frame::Request(request))?;
        match read_frame_outcome(&mut stream)? {
            ReadOutcome::Frame(Some(Frame::Reply(Ok(response)))) => Ok(response),
            ReadOutcome::Frame(Some(Frame::Reply(Err(service)))) => {
                Err(ClientError::Service(service))
            }
            ReadOutcome::Frame(Some(_)) => Err(ClientError::Transport(
                "the service answered a socket call with a non-reply frame".into(),
            )),
            ReadOutcome::Frame(None) => Err(ClientError::NoService),
            ReadOutcome::DecodeError(msg) => {
                if !is_version_probe
                    && let Err(e @ ClientError::VersionMismatch { .. }) = self.verify_version()
                {
                    return Err(e);
                }
                Err(ClientError::Transport(msg))
            }
        }
    }

    #[cfg(unix)]
    fn connect(
        &self,
        timeout: std::time::Duration,
    ) -> Result<std::os::unix::net::UnixStream, ClientError> {
        let stream = std::os::unix::net::UnixStream::connect(&self.path).map_err(map_io)?;
        stream
            .set_read_timeout(Some(timeout))
            .and_then(|()| stream.set_write_timeout(Some(timeout)))
            .map_err(map_io)?;
        Ok(stream)
    }

    #[cfg(windows)]
    fn connect(
        &self,
        _timeout: std::time::Duration,
    ) -> Result<interprocess::local_socket::Stream, ClientError> {
        use interprocess::local_socket::{GenericNamespaced, ToNsName};
        let name = pipe_name_of(&self.path)?
            .to_ns_name::<GenericNamespaced>()
            .map_err(map_io)?;
        interprocess::local_socket::ConnectOptions::new()
            .name(name)
            .connect_sync()
            .map_err(map_io)
    }

    #[cfg(not(any(unix, windows)))]
    fn connect(
        &self,
        _timeout: std::time::Duration,
    ) -> Result<std::io::Cursor<Vec<u8>>, ClientError> {
        Err(ClientError::NoService)
    }

    /// Subscribe to `Changed` notifications on a dedicated reader thread.
    /// The service confirms with `Subscribed` first, then writes
    /// [`Frame::Changed`] per persisted mutation until either side closes.
    pub fn subscribe_changed_channel(&self) -> Result<std::sync::mpsc::Receiver<u64>, ClientError> {
        let mut stream = self.connect(CALL_TIMEOUT)?;
        write_frame(&mut stream, &Frame::Request(Request::SubscribeChanged))?;
        match read_frame_outcome(&mut stream)? {
            ReadOutcome::Frame(Some(Frame::Reply(Ok(Response::Subscribed)))) => {}
            ReadOutcome::Frame(Some(Frame::Reply(Err(service)))) => {
                return Err(ClientError::Service(service));
            }
            ReadOutcome::DecodeError(msg) => {
                if let Err(e @ ClientError::VersionMismatch { .. }) = self.verify_version() {
                    return Err(e);
                }
                return Err(ClientError::Transport(msg));
            }
            _ => return Err(ClientError::NoService),
        }
        set_read_timeout(&stream, None);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(Some(Frame::Changed(rev))) = read_frame(&mut stream) {
                if tx.send(rev).is_err() {
                    return;
                }
            }
        });
        Ok(rx)
    }
}

/// One accepted/connected stream, per platform: a Unix socket on
/// Unix, a named pipe on Windows. Both are plain `Read + Write`.
#[cfg(unix)]
pub type ConnStream = std::os::unix::net::UnixStream;
#[cfg(windows)]
pub type ConnStream = interprocess::local_socket::Stream;
#[cfg(not(any(unix, windows)))]
pub type ConnStream = std::io::Cursor<Vec<u8>>;

#[cfg(any(windows, test))]
fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// The Windows pipe name for a socket path: pipes live in a flat
/// `\\.\pipe\` namespace, so combining a 64-bit FNV-1a hash of the full
/// path with a sanitized basename prevents collisions across users and
/// test directories.
#[cfg(any(windows, test))]
pub(super) fn pipe_name_str(path: &std::path::Path) -> Result<String, ClientError> {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim_end_matches(['/', '\\']);
    let base = trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty() && !s.ends_with(':'))
        .ok_or_else(|| ClientError::Transport("socket path has no file name".into()))?;
    let sanitized = sanitize_component(base).unwrap_or_else(|| "sock".to_string());
    let hash = fnv1a_64(path.as_os_str().as_encoded_bytes());
    Ok(format!("timetrack-{hash:016x}-{sanitized}"))
}

#[cfg(windows)]
fn pipe_name_of(path: &std::path::Path) -> Result<String, ClientError> {
    pipe_name_str(path)
}

/// Apply a read timeout on Unix streams; client-side timeouts on
/// non-Unix targets are enforced by [`SocketClient::call`].
pub fn set_read_timeout(stream: &ConnStream, timeout: Option<std::time::Duration>) {
    #[cfg(unix)]
    let _ = stream.set_read_timeout(timeout);
    #[cfg(not(unix))]
    let _ = (stream, timeout);
}

/// The listening side, per platform. Used by the service only.
pub struct Listener {
    #[cfg(unix)]
    inner: std::os::unix::net::UnixListener,
    #[cfg(windows)]
    inner: interprocess::local_socket::Listener,
}

impl Listener {
    /// Bind `path`. On Unix the file is created mode `0600`; the
    /// caller removes stale files first under its lock. On Windows the
    /// pipe name derives from the path and carries an owner-only ACL.
    pub fn bind(path: &std::path::Path) -> Result<Self, ClientError> {
        #[cfg(unix)]
        {
            let inner = std::os::unix::net::UnixListener::bind(path).map_err(map_io)?;
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
            Ok(Listener { inner })
        }
        #[cfg(windows)]
        {
            use interprocess::local_socket::{GenericNamespaced, ListenerOptions, ToNsName};
            use interprocess::os::windows::local_socket::ListenerOptionsExt;
            use interprocess::os::windows::security_descriptor::SecurityDescriptor;
            let name = pipe_name_of(path)?
                .to_ns_name::<GenericNamespaced>()
                .map_err(map_io)?;
            let sd = SecurityDescriptor::deserialize(widestring::u16cstr!("D:P(A;;GA;;;OW)"))
                .map_err(map_io)?;
            let inner = ListenerOptions::new()
                .name(name)
                .security_descriptor(sd)
                .create_sync()
                .map_err(map_io)?;
            Ok(Listener { inner })
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = path;
            Err(ClientError::Transport(
                "no local-socket transport on this platform yet".into(),
            ))
        }
    }

    /// The next incoming connection, blocking.
    pub fn accept(&self) -> Result<ConnStream, ClientError> {
        #[cfg(unix)]
        {
            self.inner.accept().map(|(s, _)| s).map_err(map_io)
        }
        #[cfg(windows)]
        {
            use interprocess::local_socket::traits::Listener as _;
            self.inner.accept().map_err(map_io)
        }
        #[cfg(not(any(unix, windows)))]
        {
            Err(ClientError::NoService)
        }
    }
}

/// Try once to start the sibling `timetrack-service` binary (the one
/// beside the running executable — the AppImage layout and a cargo
/// target dir agree), unless `TIMETRACK_NO_AUTOSPAWN` forbids it.
/// Best effort and silent on failure: callers keep their ordinary
/// "service not running" path either way. The spawned service replaces
/// what the AppImage's AppRun shell used to be the only starter of.
pub fn try_spawn_service() {
    if std::env::var_os(NO_AUTOSPAWN_ENV).is_some() {
        return;
    }
    // An explicit socket override means somebody else owns the service
    // lifecycle (a test rig above all): spawning our sibling with
    // default store paths there would race the rig's own service for
    // the socket and could win with the wrong store.
    if std::env::var_os(SOCKET_ENV).is_some() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = exe.parent() else { return };
    let name = if cfg!(windows) {
        "timetrack-service.exe"
    } else {
        "timetrack-service"
    };
    let candidate = dir.join(name);
    if !candidate.is_file() {
        return;
    }
    let _ = std::process::Command::new(candidate)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}
