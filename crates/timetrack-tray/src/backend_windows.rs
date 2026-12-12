/* tray/backend_windows.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! The Windows notification-area backend (#155): a native tray icon with
//! Active/Passive/NeedsAttention states, a tooltip, and a native menu that
//! mirrors the Linux structure, routed through the neutral [`dispatch`].
//!
//! The pure mapping (menu ids, menu model, icon bytes, tooltip clamp, the
//! mutex name) compiles on every target so the headless unit tests below
//! pin it without a desktop. Only the runner — the icon, the menu event
//! loop, the poll worker, and the single-instance mutex — is
//! `cfg(windows)`, with its `tray-icon`/`windows-sys` dependencies gated
//! the same way in the manifest.
//!
//! [`dispatch`]: crate::actions::dispatch

#[cfg(windows)]
use crate::menu::MenuModel;
#[cfg(windows)]
use crate::state::{NeutralStatus, TooltipState, Unwell, presentation};
#[cfg(windows)]
use crate::tray_icon_common::{build_muda_menu, drain_menu_events};
#[cfg(windows)]
use std::collections::HashMap;
#[cfg(windows)]
use std::sync::{Arc, Mutex};

pub use crate::tray_icon_common::{
    ICON_PX, NativeMenuItem as WinMenuItem, POLL_SECS, UI_TICK_MS,
    build_native_menu as build_window_menu, decode_action, encode_action, icon_rgba, keep_id,
    parse_keep_id, status_color,
};

/// The single-instance mutex: per-session (`Local\`, like the Linux
/// per-session bus name), derived from [`crate::TRAY_NAME`] so the two
/// backends cannot drift apart.
pub const SINGLE_INSTANCE_MUTEX: &str = "Local\\org.sequ.timetrack.tray";

/// The Win32 tooltip cap (`NOTIFYICONDATA.szTip`): 128 wide chars
/// including the NUL, so 127 of payload.
pub const WINDOWS_TOOLTIP_MAX: usize = 127;

/// Clamp a [`presentation`](crate::state::presentation) tooltip to what
/// the notification area shows: at most [`WINDOWS_TOOLTIP_MAX`] chars,
/// cut on a char boundary so a multibyte tail can never panic the
/// conversion.
pub fn tooltip_for_windows(description: &str) -> String {
    if description.chars().count() <= WINDOWS_TOOLTIP_MAX {
        return description.to_string();
    }
    description
        .chars()
        .take(WINDOWS_TOOLTIP_MAX)
        .collect::<String>()
}

/// Whether the Open row's target exists. A standalone tray install may
/// not ship the sibling GUI binary, so the runner logs its presence once
/// at startup and clicks degrade gracefully through neutral dispatch's
/// spawn-failure log.
pub fn gui_exe_present(program: &str) -> bool {
    !program.is_empty() && std::path::Path::new(program).is_file()
}

/// The single-instance mutex, held for the process's whole run (Windows).
/// Dropping it (on Quit, or on death) releases the name, exactly like the
/// Linux bus-name claim.
#[cfg(windows)]
pub struct SingleInstance {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl SingleInstance {
    /// Claim the tray's mutex. `None` means a tray is already running --
    /// the designed outcome of a repeated launch, not an error.
    pub fn try_claim() -> anyhow::Result<Option<Self>> {
        use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
        use windows_sys::Win32::System::Threading::CreateMutexW;
        let wide: Vec<u16> = SINGLE_INSTANCE_MUTEX
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, wide.as_ptr()) };
        if handle.is_null() {
            anyhow::bail!("could not create the single-instance mutex");
        }
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe { windows_sys::Win32::Foundation::CloseHandle(handle) };
            return Ok(None);
        }
        Ok(Some(Self { handle }))
    }
}

#[cfg(windows)]
impl Drop for SingleInstance {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.handle) };
    }
}

/// What the poll worker publishes to the UI thread: the same four inputs
/// the Linux loop gates on (menu, tooltip summary, connection health, and
/// the undo map for the gate), sent by value only when one changes.
#[cfg(windows)]
#[derive(Debug, Clone)]
struct Published {
    menu: MenuModel,
    summary: TooltipState,
    unwell: Option<Unwell>,
}

/// Auto-reset Win32 event waking the UI thread's `MsgWaitForMultipleObjectsEx`
/// when the poll worker publishes an update or exits.
#[cfg(windows)]
struct WakeEvent {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

// SAFETY: A Win32 event handle may be signaled via `SetEvent` from any thread
// while the UI thread waits in `MsgWaitForMultipleObjectsEx`; `Arc<WakeEvent>`
// ensures `CloseHandle` runs once on final drop.
#[cfg(windows)]
unsafe impl Send for WakeEvent {}
// SAFETY: See `Send` impl above.
#[cfg(windows)]
unsafe impl Sync for WakeEvent {}

#[cfg(windows)]
impl WakeEvent {
    fn new() -> anyhow::Result<Self> {
        use windows_sys::Win32::System::Threading::CreateEventW;
        let handle = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if handle.is_null() {
            anyhow::bail!("could not create the UI wake event");
        }
        Ok(Self { handle })
    }

    fn raw_handle(&self) -> windows_sys::Win32::Foundation::HANDLE {
        self.handle
    }

    fn signal(&self) {
        use windows_sys::Win32::System::Threading::SetEvent;
        let _ = unsafe { SetEvent(self.handle) };
    }
}

#[cfg(windows)]
impl Drop for WakeEvent {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.handle) };
    }
}

/// Worker-to-UI channel plus its Win32 wake handle so published updates
/// interrupt `MsgWaitForMultipleObjectsEx` immediately.
#[cfg(windows)]
struct WinNotifier {
    tx: Option<std::sync::mpsc::Sender<Published>>,
    wake: Arc<WakeEvent>,
}

#[cfg(windows)]
impl WinNotifier {
    fn new(tx: std::sync::mpsc::Sender<Published>, wake: Arc<WakeEvent>) -> Self {
        Self { tx: Some(tx), wake }
    }

    fn send(&self, published: Published) -> bool {
        let Some(tx) = self.tx.as_ref() else {
            return false;
        };
        if tx.send(published).is_err() {
            return false;
        }
        self.wake.signal();
        true
    }
}

#[cfg(windows)]
impl Drop for WinNotifier {
    fn drop(&mut self) {
        // Drop the sender before signaling so the UI thread observes
        // `Disconnected` immediately when woken.
        self.tx.take();
        self.wake.signal();
    }
}

/// Drain every pending menu click produced by `muda` on the UI thread.
#[cfg(windows)]
fn handle_menu_events(ctx: &crate::actions::DispatchContext) {
    drain_menu_events(ctx);
}

/// Apply the latest worker snapshot if one arrived, and report whether the
/// worker channel disconnected.
#[cfg(windows)]
fn drain_updates(
    rx: &std::sync::mpsc::Receiver<Published>,
    tray: &tray_icon::TrayIcon,
    last_quick_add: &Arc<Mutex<HashMap<String, String>>>,
    last: &mut Published,
) -> bool {
    let mut latest = None;
    let mut disconnected = false;
    loop {
        match rx.try_recv() {
            Ok(published) => latest = Some(published),
            Err(std::sync::mpsc::TryRecvError::Empty) => break,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                disconnected = true;
                break;
            }
        }
    }
    if let Some(published) = latest {
        match build_muda_menu(&build_window_menu(
            &published.menu,
            &crate::lock(last_quick_add),
        )) {
            Ok(menu) => tray.set_menu(Some(Box::new(menu))),
            Err(e) => eprintln!("timetrack-tray: could not rebuild the menu: {e}"),
        }
        *last = published;
    }
    disconnected
}

/// Run the Windows tray: claim single instance, show the icon, and pump
/// Win32 messages, menu clicks, and worker publishes until Quit. Blocks the
/// calling (UI) thread; the service polling lives on a worker thread, like
/// the Linux poll loop, and clicks dispatch the neutral [`TrayAction`]s.
#[cfg(windows)]
pub fn run() -> anyhow::Result<()> {
    use crate::actions::DispatchContext;
    use crate::ipc::set_shared_client;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    use tray_icon::{Icon, TrayIconBuilder};
    use windows_sys::Win32::Foundation::WAIT_FAILED;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE,
        PeekMessageW, QS_ALLINPUT, TranslateMessage, WM_QUIT,
    };

    let Some(_instance) = SingleInstance::try_claim()? else {
        println!("timetrack-tray: already running; exiting");
        return Ok(());
    };

    // Say once at startup whether the Open row's target is present beside
    // the tray; clicks degrade gracefully to neutral dispatch's
    // spawn-failure log when the GUI binary is absent.
    let argv = crate::platform::open_gui_command();
    let program = argv.first().cloned().unwrap_or_default();
    if gui_exe_present(&program) {
        println!("timetrack-tray: GUI at {program}");
    } else {
        eprintln!("timetrack-tray: no GUI at {program}; the Open row will report it");
    }

    let last_quick_add = Arc::new(Mutex::new(HashMap::new()));
    let shutdown = Arc::new(AtomicBool::new(false));
    let client_slot = Arc::new(Mutex::new(None));
    let action_error = Arc::new(Mutex::new(None));
    let ctx = DispatchContext::new(
        last_quick_add.clone(),
        shutdown.clone(),
        client_slot.clone(),
        action_error.clone(),
    );

    // The starting icon mirrors a fresh Linux item: idle-active over the
    // zero summary, replaced by the first publish within a tick.
    let (status, description) = presentation(&TooltipState::default(), None, None);
    let icon = Icon::from_rgba(icon_rgba(status), ICON_PX, ICON_PX)
        .map_err(|e| anyhow::anyhow!("could not build the tray icon: {e}"))?;
    let menu = build_muda_menu(&build_window_menu(&MenuModel::default(), &HashMap::new()))?;
    let tray = TrayIconBuilder::new()
        .with_id(crate::TRAY_NAME)
        .with_tooltip(tooltip_for_windows(&description))
        .with_icon(icon)
        .with_menu(Box::new(menu))
        .build()
        .map_err(|e| anyhow::anyhow!("could not register tray icon: {e}"))?;
    println!("timetrack-tray: registered {}", crate::TRAY_NAME);

    let wake = Arc::new(WakeEvent::new()?);
    let (tx, rx) = std::sync::mpsc::channel::<Published>();
    let notifier = WinNotifier::new(tx, wake.clone());
    // The poll worker: the Linux loop's twin, publishing state instead of
    // pushing it into a ksni handle. Detached like every dispatch worker:
    // Quit drops the process, and the flag stops the loop first anyway.
    let worker_undo = last_quick_add.clone();
    let worker_shutdown = shutdown.clone();
    let worker_slot = client_slot.clone();
    std::thread::spawn(move || {
        poll_worker(notifier, worker_undo, worker_shutdown, worker_slot);
    });

    // The last publish applied, plus the last icon state pushed: the icon
    // and tooltip only move on a real change, while `UI_TICK_MS` re-reads
    // the sticky action error so a failed click surfaces within a beat
    // even when no Win32 message or snapshot change arrived (ksni
    // re-renders on demand; here the UI thread must push).
    let mut last = Published {
        menu: MenuModel::default(),
        summary: TooltipState::default(),
        unwell: None,
    };
    let mut last_pushed: Option<(NeutralStatus, String)> = None;
    loop {
        let mut quit = false;
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            if msg.message == WM_QUIT {
                quit = true;
                break;
            }
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        handle_menu_events(&ctx);
        let disconnected = drain_updates(&rx, &tray, &last_quick_add, &mut last);
        push_status(&tray, &last, &action_error, &mut last_pushed);
        if quit {
            shutdown.store(true, Ordering::Relaxed);
            set_shared_client(&client_slot, None);
            println!("timetrack-tray: WM_QUIT received; exiting");
            break;
        }
        if disconnected {
            break;
        }
        if shutdown.load(Ordering::Relaxed) {
            // Quit stops the tray only: clear the shared slot without
            // calling the service, exactly like the Linux return path.
            set_shared_client(&client_slot, None);
            println!("timetrack-tray: quit requested; exiting");
            break;
        }
        let handles = [wake.raw_handle()];
        let waited = unsafe {
            MsgWaitForMultipleObjectsEx(
                1,
                handles.as_ptr(),
                UI_TICK_MS,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            )
        };
        if waited == WAIT_FAILED {
            let err = std::io::Error::last_os_error();
            eprintln!("timetrack-tray: UI message wait failed ({err}); exiting");
            break;
        }
    }
    Ok(())
}

/// Push the icon state plus the tooltip body when either changed.
#[cfg(windows)]
fn push_status(
    tray: &tray_icon::TrayIcon,
    last: &Published,
    action_error: &Arc<Mutex<Option<String>>>,
    last_pushed: &mut Option<(NeutralStatus, String)>,
) {
    let failed = crate::lock(action_error).clone();
    let (status, description) =
        presentation(&last.summary, last.unwell.as_ref(), failed.as_deref());
    if last_pushed.as_ref() == Some(&(status, description.clone())) {
        return;
    }
    *last_pushed = Some((status, description.clone()));
    match tray_icon::Icon::from_rgba(icon_rgba(status), ICON_PX, ICON_PX) {
        Ok(icon) => {
            if let Err(e) = tray.set_icon(Some(icon)) {
                eprintln!("timetrack-tray: could not set the tray icon: {e}");
            }
        }
        Err(e) => eprintln!("timetrack-tray: could not build the tray icon: {e}"),
    }
    if let Err(e) = tray.set_tooltip(Some(tooltip_for_windows(&description))) {
        eprintln!("timetrack-tray: could not set the tooltip: {e}");
    }
}

/// The poll worker: the Linux `run` loop's twin. It (re)connects
/// anonymously, publishes the live client in the shared slot for the menu
/// workers, snapshots, and sends a [`Published`] only when the menu, the
/// summary, the undo map, or the connection health actually changed.
/// Failures sort by `ClientError` variant, never by message text; a dead
/// connection is dropped so the next tick reconnects from scratch.
#[cfg(windows)]
fn poll_worker(
    notifier: WinNotifier,
    last_quick_add: Arc<Mutex<HashMap<String, String>>>,
    shutdown: Arc<std::sync::atomic::AtomicBool>,
    client_slot: crate::ipc::SharedClient,
) {
    use crate::ipc::{set_shared_client, shared_client};
    use crate::menu::build_menu_model;
    use crate::state::{ConnState, conn_state, unwell_of};
    use std::sync::atomic::Ordering;
    use std::time::Duration;
    use timetrack_proto::{ChangedStream, ChangedWait, Client, ClientError};

    const POLL: Duration = Duration::from_secs(POLL_SECS);

    let mut last_state: Option<ConnState> = None;
    let mut last_total_ms: Option<i64> = None;
    let mut last_menu = MenuModel::default();
    let mut last_undo: HashMap<String, String> = HashMap::new();
    let mut last_summary = TooltipState::default();
    let mut last_unwell: Option<Unwell> = None;
    let mut ever_ready = false;
    let mut changed: Option<ChangedStream> = None;

    loop {
        if shutdown.load(Ordering::Relaxed) {
            break;
        }
        // (Re)connect anonymously: `Client::connect` never requests a
        // well-known name, so a healthy service is never disturbed and an
        // absent one just fails here, before any method call.
        let client = match shared_client(&client_slot) {
            Some(c) => c,
            None => match Client::connect() {
                Ok(c) => {
                    set_shared_client(&client_slot, Some(c.clone()));
                    c
                }
                Err(e) => {
                    if last_state != Some(ConnState::NoService) {
                        last_state = Some(ConnState::NoService);
                        eprintln!("timetrack-tray: service not running ({e}); retrying");
                    }
                    if last_unwell != Some(Unwell::Down) {
                        last_unwell = Some(Unwell::Down);
                        let published = Published {
                            menu: last_menu.clone(),
                            summary: last_summary.clone(),
                            unwell: last_unwell.clone(),
                        };
                        if !notifier.send(published) {
                            break;
                        }
                    }
                    std::thread::sleep(POLL);
                    continue;
                }
            },
        };

        let version = client.verify_version();
        if version.is_ok() && changed.is_none() {
            changed = client.changed_stream().ok();
        }
        let result = version.and_then(|()| client.snapshot());
        let state = conn_state(&result);
        if last_state != Some(state) {
            last_state = Some(state);
            match &result {
                Ok(_) => println!("timetrack-tray: connected"),
                Err(ClientError::NoService) if ever_ready => {
                    eprintln!("timetrack-tray: service went away; retrying");
                }
                Err(ClientError::NoService) => {
                    eprintln!("timetrack-tray: service not running; retrying");
                }
                Err(ClientError::VersionMismatch { name }) => {
                    eprintln!(
                        "timetrack-tray: service spoke {name}; client and service are different versions"
                    );
                }
                Err(e) => eprintln!("timetrack-tray: snapshot failed: {e}"),
            }
        }

        let unwell = unwell_of(&result);
        let unwell_changed = unwell != last_unwell;
        if unwell_changed {
            last_unwell = unwell.clone();
        }

        match result {
            Ok(snapshot) => {
                ever_ready = true;
                if last_total_ms != Some(snapshot.week.total_ms) {
                    last_total_ms = Some(snapshot.week.total_ms);
                    let minutes = snapshot.week.total_ms / 60_000;
                    println!("timetrack-tray: week total {minutes} min");
                }
                let menu = build_menu_model(&snapshot);
                let undo = crate::lock(&last_quick_add).clone();
                let summary = TooltipState::from_snapshot(&snapshot);
                if unwell_changed
                    || menu != last_menu
                    || undo != last_undo
                    || summary != last_summary
                {
                    last_menu = menu.clone();
                    last_undo = undo;
                    last_summary = summary.clone();
                    let published = Published {
                        menu,
                        summary,
                        unwell: last_unwell.clone(),
                    };
                    if !notifier.send(published) {
                        break;
                    }
                }
            }
            Err(ClientError::NoService) | Err(ClientError::Transport(_)) => {
                // The service went away: drop the connection so the next
                // tick reconnects from scratch.
                set_shared_client(&client_slot, None);
                changed = None;
                if unwell_changed {
                    let published = Published {
                        menu: last_menu.clone(),
                        summary: last_summary.clone(),
                        unwell: last_unwell.clone(),
                    };
                    if !notifier.send(published) {
                        break;
                    }
                }
            }
            Err(ClientError::VersionMismatch { .. }) | Err(ClientError::Service(_)) => {
                // Keep the connection: the transport is fine. A mismatch
                // means a stale install (needs a reinstall, not a
                // reconnect); a refusal on Snapshot should not happen, and
                // retrying is harmless either way.
                if unwell_changed {
                    let published = Published {
                        menu: last_menu.clone(),
                        summary: last_summary.clone(),
                        unwell: last_unwell.clone(),
                    };
                    if !notifier.send(published) {
                        break;
                    }
                }
            }
        }

        // Wait out the fallback tick in short slices: a `Changed`
        // announcement ends the wait at once, and the slices keep Quit
        // answering within a beat instead of a full tick.
        for _ in 0..POLL.as_millis() / 100 {
            if shutdown.load(Ordering::Relaxed) {
                break;
            }
            let slice = Duration::from_millis(100);
            match changed.as_mut() {
                Some(stream) => match stream.wait_timeout(slice) {
                    ChangedWait::Changed => break,
                    ChangedWait::Ended => {
                        changed = None;
                        break;
                    }
                    ChangedWait::TimedOut => {}
                },
                None => {
                    std::thread::sleep(slice);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_instance_names_the_tray_per_session() {
        // `Local\` is the per-session namespace, matching the Linux
        // per-session bus claim; the tail is the tray's well-known name.
        assert_eq!(SINGLE_INSTANCE_MUTEX, "Local\\org.sequ.timetrack.tray");
        assert!(SINGLE_INSTANCE_MUTEX.ends_with(crate::TRAY_NAME));
    }

    #[test]
    fn short_tooltips_pass_through() {
        let tip = "Week total 1h 30m · 2 projects";
        assert_eq!(tooltip_for_windows(tip), tip);
    }

    #[test]
    fn long_tooltips_clamp_on_a_char_boundary() {
        let tip = "é".repeat(200);
        let clamped = tooltip_for_windows(&tip);
        assert_eq!(clamped.chars().count(), WINDOWS_TOOLTIP_MAX);
        assert_eq!(clamped, "é".repeat(WINDOWS_TOOLTIP_MAX));
        let tip = "x".repeat(500);
        assert_eq!(tooltip_for_windows(&tip).len(), WINDOWS_TOOLTIP_MAX);
    }

    #[test]
    fn gui_presence_follows_the_filesystem() {
        // The Open row's target exists only when a Windows GUI binary
        // sits beside the tray; otherwise the runner logs its absence.
        assert!(!gui_exe_present(""));
        assert!(!gui_exe_present("/definitely/not/here/timetrack-gui.exe"));
        let dir = std::env::temp_dir().join(format!("timetrack-tray-test-{}", std::process::id()));
        let exe = dir.join("timetrack-gui.exe");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&exe, b"fake").unwrap();
        assert!(gui_exe_present(&exe.to_string_lossy()));
        assert!(!gui_exe_present(&dir.to_string_lossy()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn wake_event_unblocks_msg_wait_from_worker_thread() {
        use windows_sys::Win32::Foundation::{WAIT_FAILED, WAIT_OBJECT_0};
        use windows_sys::Win32::UI::WindowsAndMessaging::MsgWaitForMultipleObjectsEx;

        let wake = Arc::new(WakeEvent::new().unwrap());
        let worker_wake = wake.clone();
        std::thread::spawn(move || {
            worker_wake.signal();
        })
        .join()
        .unwrap();

        let handles = [wake.raw_handle()];
        let first = unsafe { MsgWaitForMultipleObjectsEx(1, handles.as_ptr(), 5_000, 0, 0) };
        assert_eq!(first, WAIT_OBJECT_0);

        // Auto-reset clears the signal once consumed by the wait above.
        let second = unsafe { MsgWaitForMultipleObjectsEx(1, handles.as_ptr(), 0, 0, 0) };
        assert_ne!(second, WAIT_OBJECT_0);
        assert_ne!(second, WAIT_FAILED);
    }
}
