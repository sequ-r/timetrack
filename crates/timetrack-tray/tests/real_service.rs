//! tray-14 (#18): the menu round-trips against the real service binary,
//! not the in-process fake in `quick_add.rs`.
//!
//! A private bus hosts the mock watcher, the real `timetrack-service` on a
//! fresh store (so it seeds `General` itself), and the real tray binary.
//! The test clicks `+15m` over D-Bus and asserts the entry lands with the
//! week aggregate; then it undoes it and deletes a `+30m` one, asserting the
//! tray menu rebuilds behind each step (the week-total header follows the
//! store). The fake covers the menu mechanics hermetically; this covers the
//! real wire, the real seeding, and real persistence.
//!
//! Needs the service binary built first: `cargo build --package
//! timetrack-service`. `cargo test` compiles each binary's *test harness*, not
//! the binary itself, so `cargo test --workspace` alone leaves
//! `target/debug/timetrack-service` missing (CI builds it in the step before
//! the tests). It fails fast with directions rather than probing a stale
//! install.
//!
//! Linux only: the menu clicks travel over dbusmenu.

#![cfg(target_os = "linux")]

mod common;

use common::ChildGuard;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use timetrack_proto::{Client, EntrySource};

/// A workspace binary built for the same profile as this test.
///
/// Cargo does not promise one fixed path for test executables: older layouts
/// put them under `<profile>/deps/`, while newer CI layouts put them under
/// `<profile>/build/<package>-<hash>/out/`. Walk up from this executable and
/// use the first ancestor that actually contains the requested built binary.
fn workspace_bin(name: &str) -> std::path::PathBuf {
    let exe = std::env::current_exe().expect("test executable path must be known");
    let file_name = format!("{name}{}", std::env::consts::EXE_SUFFIX);

    for ancestor in exe.ancestors().skip(1) {
        let candidate = ancestor.join(&file_name);
        if candidate.is_file() {
            return candidate;
        }
    }

    // Preserve a useful path in the assertion if the service was not built.
    exe.parent()
        .expect("test executable must have a parent directory")
        .join(file_name)
}

/// Wait until the real service answers snapshots on the private bus.
/// `Client::connect` is anonymous and succeeds with no service around; the
/// first method call is what proves the name is owned.
fn wait_for_service(client: &Client, timeout: Duration) -> timetrack_proto::Snapshot {
    let deadline = Instant::now() + timeout;
    loop {
        match client.snapshot() {
            Ok(snap) => return snap,
            Err(e) => {
                if Instant::now() > deadline {
                    panic!("real service never answered snapshots: {e}");
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }
}

/// Wait until some entry with the wanted duration lands on the wanted
/// project.
fn wait_for_entry(client: &Client, project_id: &str, duration_ms: i64, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        let snap = client.snapshot().expect("snapshot must succeed");
        if snap
            .entries
            .iter()
            .any(|e| e.project_id == project_id && e.duration_ms() == duration_ms)
        {
            return;
        }
        if Instant::now() > deadline {
            panic!(
                "no {duration_ms}ms entry landed ({} entries: {:?})",
                snap.entries.len(),
                snap.entries,
            );
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn tray_round_trips_against_the_real_service() {
    async_io::block_on(async {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("timetrack-tray-real-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let address = common::start_private_bus(&dir);
        common::point_at_private_bus(&address, &dir);
        let (conn, items) = common::serve_watcher(&address).await;

        // A fresh store: the service seeds `General` itself, which is what
        // the tray menu must then offer.
        let store_path = dir.join("store.json");
        assert!(!store_path.exists(), "the store must start absent");
        let service_bin = workspace_bin("timetrack-service");
        assert!(
            service_bin.exists(),
            "no service binary at {}: run cargo build --package timetrack-service first",
            service_bin.display()
        );
        let svc_log = std::fs::File::create(dir.join("svc.log")).unwrap();
        let _svc = ChildGuard(
            Command::new(service_bin)
                .arg(&store_path)
                .env("DBUS_SESSION_BUS_ADDRESS", &address)
                .env("TZ", "UTC")
                .stdout(Stdio::null())
                .stderr(svc_log)
                .spawn()
                .expect("could not spawn timetrack-service"),
        );

        // §16: the rig pointed TIMETRACK_SOCKET at the service's private
        // socket (common::point_at_private_bus), so this whole round
        // trip -- snapshots, menu clicks, Changed below -- speaks the
        // socket, with the bus carrying only the tray menu. Connecting
        // is just naming the socket now; wait_for_service below proves
        // the bind by snapshot.
        let client = Client::connect().expect("must connect toward the private socket");
        // The seed, through the real wire: one unarchived General, no time.
        // Its id is a minted UUID (#148), so everything below names it
        // through this discovered id, never a hardcoded one.
        let snap = wait_for_service(&client, Duration::from_secs(15));
        assert_eq!(snap.projects.len(), 1);
        assert_eq!(snap.projects[0].name, "General");
        assert!(!snap.projects[0].archived);
        assert!(snap.entries.is_empty());
        let seed_id = snap.projects[0].id.clone();
        // §17: the seed persists to the SQLite database beside the legacy
        // store path the service was given; no JSON store is created.
        assert!(
            dir.join("store.db").exists(),
            "the service must persist its seed to store.db"
        );
        assert!(!store_path.exists(), "no JSON store is created any more");

        let tray_log = std::fs::File::create(dir.join("tray.log")).unwrap();
        let _tray = ChildGuard(
            Command::new(env!("CARGO_BIN_EXE_timetrack-tray"))
                .env("DBUS_SESSION_BUS_ADDRESS", &address)
                .stdout(Stdio::null())
                .stderr(tray_log)
                .spawn()
                .expect("could not spawn timetrack-tray"),
        );
        let service = common::wait_for_registration(&items).await;
        let menu = common::menu_proxy(&conn, &service).await;

        // The seeded project reaches the menu: the tray read a real snapshot.
        common::wait_for_row(&menu, "General", false, Duration::from_secs(20)).await;

        // Quick-add through the real rules; the entry lands tagged quick-add
        // with the week aggregate carrying it.
        let fifteen = 15 * 60_000;
        common::click_when_ready(&menu, "+15m", false, Duration::from_secs(20)).await;
        wait_for_entry(&client, &seed_id, fifteen, Duration::from_secs(15));
        let snap = client.snapshot().expect("snapshot must succeed");
        let entry = snap
            .entries
            .iter()
            .find(|e| e.project_id == seed_id && e.duration_ms() == fifteen)
            .expect("the entry just waited for must still be there");
        assert_eq!(
            entry.source,
            EntrySource::QuickAdd,
            "a menu quick-add is undoable, so it must be tagged: {entry:?}"
        );
        assert_eq!(snap.week.per_project.get(&seed_id), Some(&fifteen));
        let undone_id = entry.id.clone();

        // The menu rebuilds behind the store: the week-total header follows.
        common::wait_for_row(&menu, "This week: 15m", false, Duration::from_secs(20)).await;

        // Undo removes exactly the created entry; the header drops back.
        common::click_when_ready(&menu, "Undo quick-add", true, Duration::from_secs(20)).await;
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let snap = client.snapshot().expect("snapshot must succeed");
            if snap.entries.iter().all(|e| e.id != undone_id) {
                assert_eq!(snap.week.per_project.get(&seed_id).copied().unwrap_or(0), 0);
                break;
            }
            if Instant::now() > deadline {
                panic!("the quick-add was never undone: {:?}", snap.entries);
            }
            async_io::Timer::after(Duration::from_millis(200)).await;
        }
        common::wait_for_row(&menu, "This week: 0m", false, Duration::from_secs(20)).await;

        // Delete with confirmation through the real store: +30m, then the
        // confirm row stating duration and project.
        let thirty = 30 * 60_000;
        common::click_when_ready(&menu, "+30m", false, Duration::from_secs(20)).await;
        wait_for_entry(&client, &seed_id, thirty, Duration::from_secs(15));
        common::wait_for_row(&menu, "This week: 30m", false, Duration::from_secs(20)).await;
        common::click_when_ready(
            &menu,
            "Delete 30m from General",
            true,
            Duration::from_secs(20),
        )
        .await;
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let snap = client.snapshot().expect("snapshot must succeed");
            if snap.entries.iter().all(|e| e.duration_ms() != thirty) {
                assert_eq!(snap.week.per_project.get(&seed_id).copied().unwrap_or(0), 0);
                break;
            }
            if Instant::now() > deadline {
                panic!("the entry was never deleted: {:?}", snap.entries);
            }
            async_io::Timer::after(Duration::from_millis(200)).await;
        }

        // #103: a persisted mutation is announced, so an idle client
        // learns about it from the `Changed` signal instead of its next
        // poll. Subscribe first, mutate from this same client, and the
        // announcement must arrive well inside any fallback cadence.
        let mut changed = client.changed_stream().expect("must subscribe to Changed");
        // Nothing announces before a mutation: subscribing alone (and
        // the bus's owner bookkeeping behind it) is not a change.
        assert_eq!(
            changed.wait_timeout(Duration::from_millis(300)),
            timetrack_proto::ChangedWait::TimedOut,
            "no announcement without a mutation"
        );
        client
            .quick_add(&seed_id, 5 * 60_000)
            .expect("quick add must succeed");
        assert_eq!(
            changed.wait_timeout(Duration::from_secs(5)),
            timetrack_proto::ChangedWait::Changed,
            "the persisted quick-add must be announced"
        );
    });
}
