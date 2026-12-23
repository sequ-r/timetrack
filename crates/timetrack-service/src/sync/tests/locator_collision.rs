/* service/sync/locator_collision_tests.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Deterministic regression tests for source `(kind, locator)` collision handling
//! in snapshot merge (#232, ADR 0020): collision tombstones must not be cancelled
//! by a stale `delete_tombstones` entry in the same write plan, and peer versions
//! beaten by a synthesized collision tombstone must be journaled on round 1 so
//! re-merging unchanged peer sync snapshots stays idempotent.
//! Kept under `src/sync/tests/` so merge module line ceilings never count them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use timetrack_store::{
    EntryRow, ExternalSource, ExternalSourceRow, ProjectRow, SqliteStore, SyncConflictRow,
    SyncMergeWrite, SyncRows, Tombstone,
};

use super::envelope::{
    ENVELOPE_FORMAT_VERSION, Envelope, SyncedEntry, SyncedProject, SyncedSource, SyncedTombstone,
};
use super::merge::merge_snapshots;

const NOW_MS: i64 = 1_750_000_000_000;
const CREATED_AT: i64 = NOW_MS - 3_600_000;
const DEV_LOCAL: &str = "0123456789abcdef0123456789abcdef";
const PEER_DEVS: [&str; 4] = [
    "11111111111111111111111111111111",
    "22222222222222222222222222222222",
    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    "fedcba9876543210fedcba9876543210",
];

const PROJ_IDS: [&str; 4] = [
    "11111111-1111-4111-8111-000000000001",
    "11111111-1111-4111-8111-000000000002",
    "11111111-1111-4111-8111-000000000003",
    "11111111-1111-4111-8111-000000000004",
];

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct StoreFixture {
    store: SqliteStore,
    _guard: TempDirGuard,
}

impl StoreFixture {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let dir = std::env::temp_dir().join(format!(
            "tt-loc232-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = SqliteStore::open_at(&dir.join("store.json")).unwrap();
        Self {
            store,
            _guard: TempDirGuard(dir),
        }
    }
}

fn mix64(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn content_hash(family: u64, id: &str, updated_at: i64, device_id: &str) -> u64 {
    let mut h = family.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ (updated_at as u64).rotate_left(17);
    for b in id.bytes().chain(device_id.bytes()) {
        h = mix64(h ^ u64::from(b));
    }
    h
}

fn src_row(id: &str, updated_at: i64, dev: &str) -> ExternalSourceRow {
    let h = content_hash(3, id, updated_at, dev);
    let locators = ["https://cal.example/a", "https://cal.example/b"];
    ExternalSourceRow {
        source: ExternalSource {
            id: id.to_string(),
            kind: if h.is_multiple_of(3) {
                "ics_url"
            } else {
                "caldav"
            }
            .to_string(),
            locator: locators[(h % 2) as usize].to_string(),
            project_id: if h.is_multiple_of(5) {
                None
            } else {
                Some(PROJ_IDS[(h % 4) as usize].to_string())
            },
            label: format!("Cal {} {}", h % 13, &dev[..4]),
            cred_ref: None,
            cred_username: None,
        },
        created_at: CREATED_AT,
        updated_at,
        device_id: dev.to_string(),
    }
}

fn tombstone(id: &str, kind: &str, deleted_at: i64, dev: &str) -> Tombstone {
    Tombstone {
        id: id.to_string(),
        kind: kind.to_string(),
        deleted_at,
        device_id: dev.to_string(),
    }
}

fn synced_proj(p: &ProjectRow) -> SyncedProject {
    SyncedProject {
        id: p.project.id.clone(),
        name: p.project.name.clone(),
        colour: p.project.colour,
        archived: p.project.archived,
        created_at: p.created_at,
        updated_at: p.updated_at,
        device_id: p.device_id.clone(),
    }
}

fn synced_entry(e: &EntryRow) -> SyncedEntry {
    SyncedEntry {
        id: e.entry.id.clone(),
        project_id: e.entry.project_id.clone(),
        description: e.entry.description.clone(),
        started_at: e.entry.started_at,
        ended_at: e.entry.ended_at,
        source: e.entry.source,
        note: e.entry.note.clone(),
        external_source_id: e.external_source_id.clone(),
        external_uid: e.external_uid.clone(),
        external_started_at: e.external_started_at,
        created_at: e.created_at,
        updated_at: e.updated_at,
        device_id: e.device_id.clone(),
    }
}

fn synced_src(s: &ExternalSourceRow) -> SyncedSource {
    SyncedSource {
        id: s.source.id.clone(),
        kind: s.source.kind.clone(),
        locator: s.source.locator.clone(),
        project_id: s.source.project_id.clone(),
        label: s.source.label.clone(),
        created_at: s.created_at,
        updated_at: s.updated_at,
        device_id: s.device_id.clone(),
    }
}

fn envelope_from_rows(
    dev: &str,
    published_at: i64,
    merged_through: i64,
    rows: &SyncRows,
) -> Envelope {
    Envelope {
        format_version: ENVELOPE_FORMAT_VERSION,
        device_id: dev.to_string(),
        published_at,
        merged_through,
        compacted_through: 0,
        projects: rows.projects.iter().map(synced_proj).collect(),
        entries: rows.entries.iter().map(synced_entry).collect(),
        sources: rows.sources.iter().map(synced_src).collect(),
        tombstones: rows
            .tombstones
            .iter()
            .map(|t| SyncedTombstone {
                id: t.id.clone(),
                kind: t.kind.clone(),
                deleted_at: t.deleted_at,
                device_id: t.device_id.clone(),
            })
            .collect(),
    }
}

fn seed_store(store: &SqliteStore, rows: &SyncRows) {
    store
        .apply_sync_merge(&SyncMergeWrite {
            upsert_projects: rows.projects.clone(),
            upsert_entries: rows.entries.clone(),
            upsert_sources: rows.sources.clone(),
            upsert_tombstones: rows.tombstones.clone(),
            ..Default::default()
        })
        .unwrap();
}

#[derive(Debug, PartialEq, Eq)]
struct DomainRows {
    projects: BTreeMap<String, ProjectRow>,
    entries: BTreeMap<String, EntryRow>,
    sources: BTreeMap<String, ExternalSourceRow>,
    tombstones: BTreeMap<(String, String), Tombstone>,
}

fn domain_rows(rows: &SyncRows) -> DomainRows {
    DomainRows {
        projects: rows
            .projects
            .iter()
            .map(|r| (r.project.id.clone(), r.clone()))
            .collect(),
        entries: rows
            .entries
            .iter()
            .map(|r| (r.entry.id.clone(), r.clone()))
            .collect(),
        sources: rows
            .sources
            .iter()
            .map(|r| (r.source.id.clone(), r.clone()))
            .collect(),
        tombstones: rows
            .tombstones
            .iter()
            .map(|t| ((t.id.clone(), t.kind.clone()), t.clone()))
            .collect(),
    }
}

type JournalKey = (
    String,
    String,
    i64,
    i64,
    String,
    i64,
    String,
    String,
    Option<i64>,
);

fn journal_keys(rows: &[SyncConflictRow]) -> BTreeSet<JournalKey> {
    // SyncConflictRow.id is a fresh UUIDv4 per make_conflict_row call; SQLite's
    // journal identity is (kind, record_id, loser_updated_at, loser_device_id).
    rows.iter()
        .map(|c| {
            (
                c.kind.clone(),
                c.record_id.clone(),
                c.recorded_at,
                c.loser_updated_at,
                c.loser_device_id.clone(),
                c.winner_updated_at,
                c.winner_device_id.clone(),
                c.loser_payload.clone(),
                c.restored_at,
            )
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Regression tests (#232)
// ---------------------------------------------------------------------------

#[test]
fn merge_locator_collision_tombstone_is_not_cancelled_by_stale_delete_plan() {
    // Minimal reproducer for the write-plan contradiction found by proptest:
    // a peer live version resurrects a locally tombstoned source in resolve_family
    // (putting (id, "source") into delete_tombstones), then offline (kind, locator)
    // dedup picks another live source and tombstones this one via upsert_tombstones.
    // Before the fix, apply_sync_merge ran delete_tombstones AFTER upsert_tombstones
    // and silently erased the new tombstone, so merge 2 resurrected the source.
    let now_ms = 1_000_000i64;
    let loc = "https://cal.example/shared";

    let mut keep = src_row("src-keep", 800, DEV_LOCAL);
    keep.source.kind = "caldav".into();
    keep.source.locator = loc.into();
    let local = SyncRows {
        sources: vec![keep],
        tombstones: vec![tombstone("src-drop", "source", 600, DEV_LOCAL)],
        ..Default::default()
    };

    let mut drop_peer = src_row("src-drop", 700, PEER_DEVS[2]);
    drop_peer.source.kind = "caldav".into();
    drop_peer.source.locator = loc.into();
    let env = envelope_from_rows(
        PEER_DEVS[0],
        990,
        0,
        &SyncRows {
            sources: vec![drop_peer],
            ..Default::default()
        },
    );

    let fix = StoreFixture::new("tomb-cancel");
    seed_store(&fix.store, &local);
    let rows0 = fix.store.load_sync_rows().unwrap();
    let cfg0 = fix.store.sync_config().unwrap();
    let out1 = merge_snapshots(
        DEV_LOCAL,
        &rows0,
        &cfg0,
        &[],
        std::slice::from_ref(&env),
        &[],
        now_ms,
        false,
    );

    assert!(
        out1.write
            .upsert_tombstones
            .iter()
            .any(|t| t.id == "src-drop" && t.kind == "source" && t.deleted_at == 800)
    );
    assert!(
        !out1
            .write
            .delete_tombstones
            .iter()
            .any(|(id, kind)| id == "src-drop" && kind == "source"),
        "losing source tombstone must not also be in delete_tombstones"
    );

    fix.store.apply_sync_merge(&out1.write).unwrap();
    let stored1 = fix.store.load_sync_rows().unwrap();
    assert!(stored1.sources.iter().any(|s| s.source.id == "src-keep"));
    assert!(!stored1.sources.iter().any(|s| s.source.id == "src-drop"));
    assert!(
        stored1
            .tombstones
            .iter()
            .any(|t| t.id == "src-drop" && t.kind == "source" && t.deleted_at == 800),
        "winning tombstone for src-drop must persist in SQLite"
    );

    // Re-merge with same envelope and now_ms: no resurrection, no domain changes.
    let cfg1 = fix.store.sync_config().unwrap();
    let prev1 = fix.store.sync_peers().unwrap();
    let out2 = merge_snapshots(
        DEV_LOCAL,
        &stored1,
        &cfg1,
        &prev1,
        std::slice::from_ref(&env),
        &[],
        now_ms,
        false,
    );
    fix.store.apply_sync_merge(&out2.write).unwrap();
    let stored2 = fix.store.load_sync_rows().unwrap();
    assert_eq!(out2.applied_changes, 0);
    assert_eq!(domain_rows(&stored1), domain_rows(&stored2));
}

#[test]
fn merge_locator_collision_conflict_journal_idempotent_from_first_round() {
    // Minimal reproducer for round-2 conflict journal growth on duplicate-source
    // (kind, locator) collisions: L and W arrive together in one peer envelope,
    // W wins the locator collision and tombstones L while local store is empty.
    // Before the fix, round 1 wrote zero conflicts for L, and round 2 journaled L's
    // live version as newly beaten by L's synthetic tombstone.
    let loc = "https://cal.example/shared";
    let mut l = src_row("src-l", NOW_MS + 5_000, PEER_DEVS[2]);
    l.source.kind = "caldav".into();
    l.source.locator = loc.into();
    let mut w = src_row("src-w", NOW_MS + 10_000, PEER_DEVS[3]);
    w.source.kind = "caldav".into();
    w.source.locator = loc.into();
    let env = envelope_from_rows(
        PEER_DEVS[0],
        NOW_MS - 60_000,
        0,
        &SyncRows {
            sources: vec![l, w],
            ..Default::default()
        },
    );

    let fix = StoreFixture::new("loc-journal-idem");
    seed_store(&fix.store, &SyncRows::default());

    let rows0 = fix.store.load_sync_rows().unwrap();
    let cfg0 = fix.store.sync_config().unwrap();
    let out1 = merge_snapshots(
        DEV_LOCAL,
        &rows0,
        &cfg0,
        &[],
        std::slice::from_ref(&env),
        &[],
        NOW_MS,
        false,
    );
    fix.store.apply_sync_merge(&out1.write).unwrap();
    let rows1 = fix.store.load_sync_rows().unwrap();
    let journal1 = fix.store.sync_conflicts(true).unwrap();
    assert!(
        journal1.iter().any(|c| c.kind == "source"
            && c.record_id == "src-l"
            && c.loser_updated_at == NOW_MS + 5_000),
        "losing source version beaten by the locator winner must be journaled on round 1"
    );

    let cfg1 = fix.store.sync_config().unwrap();
    let prev1 = fix.store.sync_peers().unwrap();
    let out2 = merge_snapshots(
        DEV_LOCAL,
        &rows1,
        &cfg1,
        &prev1,
        std::slice::from_ref(&env),
        &[],
        NOW_MS,
        false,
    );
    fix.store.apply_sync_merge(&out2.write).unwrap();
    let rows2 = fix.store.load_sync_rows().unwrap();
    let journal2 = fix.store.sync_conflicts(true).unwrap();

    assert_eq!(out2.applied_changes, 0);
    assert_eq!(domain_rows(&rows1), domain_rows(&rows2));
    assert_eq!(journal_keys(&journal1), journal_keys(&journal2));
    assert_eq!(journal1.len(), journal2.len());
}
