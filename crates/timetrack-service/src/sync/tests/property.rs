/* service/sync/tests/property.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Property-based tests for folder-sync merge (#217, ADR 0020, #213):
//! order-independence of active peer order, idempotence/convergence on
//! re-merge against a real SQLite store, tombstone non-resurrection, and
//! bounded clock-skew precedence. Kept under src/sync/tests/ so the module
//! line ceiling never counts these lines.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use proptest::prelude::*;
use timetrack_core::{Entry, EntrySource, Project};
use timetrack_store::{
    EntryRow, ExternalSource, ExternalSourceRow, ProjectRow, SqliteStore, SyncConfig,
    SyncConflictRow, SyncMergeWrite, SyncRows, Tombstone,
};

use super::envelope::{
    ENVELOPE_FORMAT_VERSION, Envelope, SyncedEntry, SyncedProject, SyncedSource, SyncedTombstone,
};
use super::merge::{MAX_CLOCK_SKEW_MS, merge_snapshots};

const NOW_MS: i64 = 1_750_000_000_000;
const CREATED_AT: i64 = NOW_MS - 3_600_000;
const DEV_LOCAL: &str = "0123456789abcdef0123456789abcdef";
const PEER_DEVS: [&str; 4] = [
    "11111111111111111111111111111111",
    "22222222222222222222222222222222",
    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    "fedcba9876543210fedcba9876543210",
];
const AUTH_DEVS: [&str; 5] = [
    DEV_LOCAL,
    PEER_DEVS[0],
    PEER_DEVS[1],
    PEER_DEVS[2],
    PEER_DEVS[3],
];

const PROJ_IDS: [&str; 4] = [
    "11111111-1111-4111-8111-000000000001",
    "11111111-1111-4111-8111-000000000002",
    "11111111-1111-4111-8111-000000000003",
    "11111111-1111-4111-8111-000000000004",
];
const ENTRY_IDS: [&str; 8] = [
    "22222222-2222-4222-8222-000000000001",
    "22222222-2222-4222-8222-000000000002",
    "22222222-2222-4222-8222-000000000003",
    "22222222-2222-4222-8222-000000000004",
    "22222222-2222-4222-8222-000000000005",
    "22222222-2222-4222-8222-000000000006",
    "22222222-2222-4222-8222-000000000007",
    "22222222-2222-4222-8222-000000000008",
];
const SRC_IDS: [&str; 3] = [
    "33333333-3333-4333-8333-000000000001",
    "33333333-3333-4333-8333-000000000002",
    "33333333-3333-4333-8333-000000000003",
];

// ---------------------------------------------------------------------------
// Fixtures and generators
// ---------------------------------------------------------------------------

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
            "tt-prop217-{tag}-{}-{}",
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

/// Content depends deterministically on the version identity (family, id,
/// updated_at, device_id) so two candidates with the same LWW version key
/// always agree on content, while distinct versions vary in content.
fn content_hash(family: u64, id: &str, updated_at: i64, device_id: &str) -> u64 {
    let mut h = family.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ (updated_at as u64).rotate_left(17);
    for b in id.bytes().chain(device_id.bytes()) {
        h = mix64(h ^ u64::from(b));
    }
    h
}

fn proj_row(id: &str, updated_at: i64, dev: &str) -> ProjectRow {
    let h = content_hash(1, id, updated_at, dev);
    let names = ["Alpha", "Béta", "Café ☕", "Gamma"];
    ProjectRow {
        project: Project {
            id: id.to_string(),
            name: format!(
                "{}-{}-{}",
                names[(h % 4) as usize],
                updated_at % 1_000_003,
                &dev[..4]
            ),
            colour: if h.is_multiple_of(3) {
                None
            } else {
                Some(0x2ea043 + (h % 50) as u32)
            },
            archived: (h >> 4).is_multiple_of(5),
        },
        created_at: CREATED_AT,
        updated_at,
        device_id: dev.to_string(),
    }
}

fn entry_row(id: &str, updated_at: i64, dev: &str) -> EntryRow {
    let h = content_hash(2, id, updated_at, dev);
    let started_at = NOW_MS - 3_600_000;
    let ended_at = started_at + ((h >> 8) % 120) as i64 * 60_000 + 60_000;
    let source = [
        EntrySource::Manual,
        EntrySource::QuickAdd,
        EntrySource::External,
    ][(h % 3) as usize];
    EntryRow {
        entry: Entry {
            id: id.to_string(),
            project_id: PROJ_IDS[(h % 4) as usize].to_string(),
            description: format!("desc-{}-{}", h % 101, &dev[..4]),
            started_at,
            ended_at,
            source,
            note: if h.is_multiple_of(4) {
                None
            } else {
                Some(format!("note-{}-☕", h % 97))
            },
        },
        external_source_id: None,
        external_uid: None,
        external_started_at: None,
        created_at: CREATED_AT,
        updated_at,
        device_id: dev.to_string(),
    }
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

#[derive(Debug, Clone)]
enum Cell {
    Absent,
    Live { ts: i64, dev: usize },
    Tomb { ts: i64, dev: usize },
}

fn non_skew_ts() -> impl Strategy<Value = i64> {
    // Bounded non-skewed window around NOW_MS: well inside MAX_CLOCK_SKEW_MS
    // (600_000) and far inside the 90-day active horizon.
    (-1_000_000i64..=60_000).prop_map(|off| NOW_MS + off)
}

fn cell_strategy() -> impl Strategy<Value = Cell> {
    prop_oneof![
        3 => Just(Cell::Absent),
        4 => (non_skew_ts(), 0usize..5).prop_map(|(ts, dev)| Cell::Live { ts, dev }),
        3 => (non_skew_ts(), 0usize..5).prop_map(|(ts, dev)| Cell::Tomb { ts, dev }),
    ]
}

#[derive(Default)]
struct FamilyParts {
    projects: Vec<ProjectRow>,
    entries: Vec<EntryRow>,
    sources: Vec<ExternalSourceRow>,
    tombstones: Vec<Tombstone>,
}

fn parts_from_cells(cells: &[Cell], ids: &[&str], kind: &str) -> FamilyParts {
    let mut out = FamilyParts::default();
    for (cell, id) in cells.iter().zip(ids.iter()) {
        match cell {
            Cell::Absent => {}
            Cell::Live { ts, dev } => {
                let author = AUTH_DEVS[*dev];
                match kind {
                    "project" => out.projects.push(proj_row(id, *ts, author)),
                    "entry" => out.entries.push(entry_row(id, *ts, author)),
                    "source" => out.sources.push(src_row(id, *ts, author)),
                    _ => unreachable!(),
                }
            }
            Cell::Tomb { ts, dev } => {
                out.tombstones
                    .push(tombstone(id, kind, *ts, AUTH_DEVS[*dev]));
            }
        }
    }
    out
}

fn merge_parts(parts: [FamilyParts; 3], local: bool) -> SyncRows {
    let mut iter = parts.into_iter();
    let p = iter.next().unwrap();
    let e = iter.next().unwrap();
    let s = iter.next().unwrap();
    let mut tombstones = p.tombstones;
    tombstones.extend(e.tombstones);
    tombstones.extend(s.tombstones);
    let mut sources = s.sources;

    if local {
        // A real SQLite store never holds two rows with the same UNIQUE(kind, locator)
        // nor both a live row and a tombstone for the same id.
        let live_p: BTreeSet<&str> = p.projects.iter().map(|r| r.project.id.as_str()).collect();
        let live_e: BTreeSet<&str> = e.entries.iter().map(|r| r.entry.id.as_str()).collect();
        let live_s: BTreeSet<&str> = sources.iter().map(|r| r.source.id.as_str()).collect();
        tombstones.retain(|t| match t.kind.as_str() {
            "project" => !live_p.contains(t.id.as_str()),
            "entry" => !live_e.contains(t.id.as_str()),
            "source" => !live_s.contains(t.id.as_str()),
            _ => true,
        });
        let mut seen_loc = BTreeSet::new();
        sources.retain(|r| seen_loc.insert((r.source.kind.clone(), r.source.locator.clone())));
    }

    SyncRows {
        projects: p.projects,
        entries: e.entries,
        sources,
        tombstones,
    }
}

fn rows_from_triple(pc: &[Cell], ec: &[Cell], sc: &[Cell], local: bool) -> SyncRows {
    merge_parts(
        [
            parts_from_cells(pc, &PROJ_IDS, "project"),
            parts_from_cells(ec, &ENTRY_IDS, "entry"),
            parts_from_cells(sc, &SRC_IDS, "source"),
        ],
        local,
    )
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

#[derive(Debug, Clone)]
struct RawSnap {
    pub_off: i64,
    mt: i64,
    pc: Vec<Cell>,
    ec: Vec<Cell>,
    sc: Vec<Cell>,
}

fn raw_snap_strategy() -> impl Strategy<Value = RawSnap> {
    (
        0i64..120_000i64,
        0i64..=100_000i64,
        prop::collection::vec(cell_strategy(), 4),
        prop::collection::vec(cell_strategy(), 8),
        prop::collection::vec(cell_strategy(), 3),
    )
        .prop_map(|(pub_off, mt, pc, ec, sc)| RawSnap {
            pub_off,
            mt,
            pc,
            ec,
            sc,
        })
}

fn local_rows_strategy() -> impl Strategy<Value = SyncRows> {
    (
        prop::collection::vec(cell_strategy(), 4),
        prop::collection::vec(cell_strategy(), 8),
        prop::collection::vec(cell_strategy(), 3),
    )
        .prop_map(|(pc, ec, sc)| rows_from_triple(&pc, &ec, &sc, true))
}

fn build_peers(raws: &[RawSnap], k: usize, pick_seed: &[u8; 4]) -> Vec<Envelope> {
    let mut peers: Vec<Envelope> = raws
        .iter()
        .enumerate()
        .map(|(i, raw)| {
            envelope_from_rows(
                PEER_DEVS[i],
                NOW_MS - 120_000 + raw.pub_off,
                raw.mt,
                &rows_from_triple(&raw.pc, &raw.ec, &raw.sc, false),
            )
        })
        .collect();
    fisher_yates(&mut peers, pick_seed);
    peers.truncate(k);
    peers
}

fn fisher_yates<T>(items: &mut [T], seeds: &[u8]) {
    for (idx, seed) in seeds.iter().enumerate().take(items.len().saturating_sub(1)) {
        let i = items.len() - 1 - idx;
        let j = (*seed as usize) % (i + 1);
        items.swap(i, j);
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

// ---------------------------------------------------------------------------
// Normalized semantic comparisons (never raw Vec order or random UUID row ids)
// ---------------------------------------------------------------------------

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

#[derive(Debug, PartialEq, Eq)]
struct DomainWrite {
    up_projects: BTreeMap<String, ProjectRow>,
    del_projects: BTreeSet<String>,
    up_entries: BTreeMap<String, EntryRow>,
    del_entries: BTreeSet<String>,
    up_sources: BTreeMap<String, ExternalSourceRow>,
    del_sources: BTreeSet<String>,
    up_tombs: BTreeMap<(String, String), Tombstone>,
    del_tombs: BTreeSet<(String, String)>,
}

fn domain_write(w: &SyncMergeWrite) -> DomainWrite {
    DomainWrite {
        up_projects: w
            .upsert_projects
            .iter()
            .map(|r| (r.project.id.clone(), r.clone()))
            .collect(),
        del_projects: w.delete_projects.iter().cloned().collect(),
        up_entries: w
            .upsert_entries
            .iter()
            .map(|r| (r.entry.id.clone(), r.clone()))
            .collect(),
        del_entries: w.delete_entries.iter().cloned().collect(),
        up_sources: w
            .upsert_sources
            .iter()
            .map(|r| (r.source.id.clone(), r.clone()))
            .collect(),
        del_sources: w.delete_sources.iter().cloned().collect(),
        up_tombs: w
            .upsert_tombstones
            .iter()
            .map(|t| ((t.id.clone(), t.kind.clone()), t.clone()))
            .collect(),
        del_tombs: w.delete_tombstones.iter().cloned().collect(),
    }
}

fn assert_no_duplicate_plan_ids(w: &SyncMergeWrite) -> Result<(), TestCaseError> {
    let dw = domain_write(w);
    prop_assert_eq!(
        dw.up_projects.len(),
        w.upsert_projects.len(),
        "duplicate project upserts"
    );
    prop_assert_eq!(
        dw.up_entries.len(),
        w.upsert_entries.len(),
        "duplicate entry upserts"
    );
    prop_assert_eq!(
        dw.up_sources.len(),
        w.upsert_sources.len(),
        "duplicate source upserts"
    );
    prop_assert_eq!(
        dw.up_tombs.len(),
        w.upsert_tombstones.len(),
        "duplicate tombstone upserts"
    );
    prop_assert_eq!(
        dw.del_projects.len(),
        w.delete_projects.len(),
        "duplicate project deletes"
    );
    prop_assert_eq!(
        dw.del_entries.len(),
        w.delete_entries.len(),
        "duplicate entry deletes"
    );
    prop_assert_eq!(
        dw.del_sources.len(),
        w.delete_sources.len(),
        "duplicate source deletes"
    );
    prop_assert_eq!(
        dw.del_tombs.len(),
        w.delete_tombstones.len(),
        "duplicate tombstone deletes"
    );
    // A transactional plan must never both upsert and delete the same tombstone key
    // (apply_sync_merge runs deletes after upserts, which would erase the upsert).
    let up_tomb_keys: BTreeSet<(String, String)> = dw.up_tombs.keys().cloned().collect();
    for key in &dw.del_tombs {
        prop_assert!(
            !up_tomb_keys.contains(key),
            "tombstone {key:?} in both upsert and delete plan"
        );
    }
    for id in &dw.del_projects {
        prop_assert!(
            !dw.up_projects.contains_key(id),
            "project {id} both upserted and deleted"
        );
    }
    for id in &dw.del_entries {
        prop_assert!(
            !dw.up_entries.contains_key(id),
            "entry {id} both upserted and deleted"
        );
    }
    for id in &dw.del_sources {
        prop_assert!(
            !dw.up_sources.contains_key(id),
            "source {id} both upserted and deleted"
        );
    }
    Ok(())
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
// Properties
// ---------------------------------------------------------------------------

proptest! {
    #[test]
    fn merge_domain_is_independent_of_active_peer_order(
        local in local_rows_strategy(),
        cfg_mt in 0i64..=50_000,
        raws in prop::collection::vec(raw_snap_strategy(), 4),
        k in 2usize..=4,
        pick_seed in prop::array::uniform4(any::<u8>()),
        perm_seed in prop::array::uniform4(any::<u8>()),
    ) {
        let peers = build_peers(&raws, k, &pick_seed);
        let cfg = SyncConfig {
            merged_through: cfg_mt,
            ..Default::default()
        };

        let base = merge_snapshots(DEV_LOCAL, &local, &cfg, &[], &peers, &[], NOW_MS, false);

        let mut shuffled = peers.clone();
        fisher_yates(&mut shuffled, &perm_seed);
        let perm = merge_snapshots(DEV_LOCAL, &local, &cfg, &[], &shuffled, &[], NOW_MS, false);

        let mut reversed = peers.clone();
        reversed.reverse();
        let rev = merge_snapshots(DEV_LOCAL, &local, &cfg, &[], &reversed, &[], NOW_MS, false);

        assert_no_duplicate_plan_ids(&base.write)?;
        assert_no_duplicate_plan_ids(&perm.write)?;
        assert_no_duplicate_plan_ids(&rev.write)?;

        // Domain upserts/deletes and tombstones must be identical sets/maps.
        prop_assert_eq!(domain_write(&base.write), domain_write(&perm.write));
        prop_assert_eq!(domain_write(&base.write), domain_write(&rev.write));
        prop_assert_eq!(base.applied_changes, perm.applied_changes);
        prop_assert_eq!(base.applied_changes, rev.applied_changes);
        prop_assert_eq!(base.write.merged_through, perm.write.merged_through);
        prop_assert_eq!(base.write.merged_through, rev.write.merged_through);
        prop_assert_eq!(base.write.compacted_through, perm.write.compacted_through);
        prop_assert_eq!(base.should_publish, perm.should_publish);

        // End-to-end: applying each write plan to an identical seeded SQLite store
        // yields the same persisted domain records.
        let fa = StoreFixture::new("order-a");
        let fb = StoreFixture::new("order-b");
        seed_store(&fa.store, &local);
        seed_store(&fb.store, &local);
        fa.store.apply_sync_merge(&base.write).unwrap();
        fb.store.apply_sync_merge(&perm.write).unwrap();
        let rows_a = fa.store.load_sync_rows().unwrap();
        let rows_b = fb.store.load_sync_rows().unwrap();
        prop_assert_eq!(rows_a.projects.len(), rows_b.projects.len());
        prop_assert_eq!(rows_a.entries.len(), rows_b.entries.len());
        prop_assert_eq!(rows_a.sources.len(), rows_b.sources.len());
        prop_assert_eq!(rows_a.tombstones.len(), rows_b.tombstones.len());
        prop_assert_eq!(domain_rows(&rows_a), domain_rows(&rows_b));
    }

    #[test]
    fn merge_persisted_conflict_journal_is_order_independent_across_peers(
        local in local_rows_strategy(),
        raws in prop::collection::vec(raw_snap_strategy(), 4),
        k in 2usize..=4,
        pick_seed in prop::array::uniform4(any::<u8>()),
        perm_seed in prop::array::uniform4(any::<u8>()),
    ) {
        let peers = build_peers(&raws, k, &pick_seed);
        let mut shuffled = peers.clone();
        fisher_yates(&mut shuffled, &perm_seed);
        let cfg = SyncConfig::default();

        let fa = StoreFixture::new("jorder-a");
        let fb = StoreFixture::new("jorder-b");
        seed_store(&fa.store, &local);
        seed_store(&fb.store, &local);
        let rows = fa.store.load_sync_rows().unwrap();

        let out_a = merge_snapshots(DEV_LOCAL, &rows, &cfg, &[], &peers, &[], NOW_MS, false);
        let out_b = merge_snapshots(DEV_LOCAL, &rows, &cfg, &[], &shuffled, &[], NOW_MS, false);
        fa.store.apply_sync_merge(&out_a.write).unwrap();
        fb.store.apply_sync_merge(&out_b.write).unwrap();

        let ja = journal_keys(&fa.store.sync_conflicts(true).unwrap());
        let jb = journal_keys(&fb.store.sync_conflicts(true).unwrap());
        prop_assert_eq!(ja.len(), fa.store.sync_conflicts(true).unwrap().len(), "no duplicate journal tuples");
        prop_assert_eq!(jb.len(), fb.store.sync_conflicts(true).unwrap().len(), "no duplicate journal tuples");
        prop_assert_eq!(ja, jb, "persisted conflict journal sets must not depend on envelope order");
    }

    #[test]
    fn merge_is_idempotent_on_remerge_with_same_peers_and_now(
        local in local_rows_strategy(),
        raws in prop::collection::vec(raw_snap_strategy(), 4),
        k in 2usize..=4,
        pick_seed in prop::array::uniform4(any::<u8>()),
    ) {
        let peers = build_peers(&raws, k, &pick_seed);

        let fix = StoreFixture::new("idem");
        seed_store(&fix.store, &local);

        // First sync round (mirrors interface/sync.rs sync_now).
        let rows0 = fix.store.load_sync_rows().unwrap();
        let cfg0 = fix.store.sync_config().unwrap();
        let prev0 = fix.store.sync_peers().unwrap();
        let out1 = merge_snapshots(DEV_LOCAL, &rows0, &cfg0, &prev0, &peers, &[], NOW_MS, false);
        assert_no_duplicate_plan_ids(&out1.write)?;
        fix.store.apply_sync_merge(&out1.write).unwrap();

        let rows1 = fix.store.load_sync_rows().unwrap();
        let journal1 = journal_keys(&fix.store.sync_conflicts(true).unwrap());
        let unresolved1 = fix.store.sync_conflicts(false).unwrap().len();

        // Second sync round with identical peer envelopes and identical now_ms.
        let rows1_read = fix.store.load_sync_rows().unwrap();
        let cfg1 = fix.store.sync_config().unwrap();
        let prev1 = fix.store.sync_peers().unwrap();
        let out2 = merge_snapshots(DEV_LOCAL, &rows1_read, &cfg1, &prev1, &peers, &[], NOW_MS, false);
        assert_no_duplicate_plan_ids(&out2.write)?;
        fix.store.apply_sync_merge(&out2.write).unwrap();

        let rows2 = fix.store.load_sync_rows().unwrap();
        let journal2 = journal_keys(&fix.store.sync_conflicts(true).unwrap());
        let unresolved2 = fix.store.sync_conflicts(false).unwrap().len();

        // No further domain record changes proposed or persisted.
        prop_assert_eq!(
            out2.applied_changes, 0,
            "second merge applied_changes: {:?}",
            out2.write
        );
        prop_assert!(
            out2.write.upsert_tombstones.is_empty(),
            "unexpected tombstone upserts on merge 2: {:?}",
            out2.write.upsert_tombstones
        );
        prop_assert!(
            out2.write.delete_tombstones.is_empty(),
            "unexpected tombstone deletes on merge 2: {:?}",
            out2.write.delete_tombstones
        );

        prop_assert_eq!(rows1.projects.len(), rows2.projects.len());
        prop_assert_eq!(rows1.entries.len(), rows2.entries.len());
        prop_assert_eq!(rows1.sources.len(), rows2.sources.len());
        prop_assert_eq!(rows1.tombstones.len(), rows2.tombstones.len());
        prop_assert_eq!(domain_rows(&rows1), domain_rows(&rows2));

        // No new conflict rows in the persisted journal (SQLite UNIQUE(...) with
        // ON CONFLICT DO NOTHING dedups journal proposals per ADR 0020 / #213).
        prop_assert_eq!(unresolved1, unresolved2, "unresolved conflict count grew on merge 2");
        prop_assert!(
            journal1 == journal2,
            "persisted conflict journal changed on identical re-merge: new_only={:?} gone_only={:?}",
            journal2.difference(&journal1).collect::<Vec<_>>(),
            journal1.difference(&journal2).collect::<Vec<_>>(),
        );
    }

    #[test]
    fn winning_non_skew_tombstone_never_resurrects_older_or_equal_versions(
        local in local_rows_strategy(),
        raws in prop::collection::vec(raw_snap_strategy(), 4),
        k in 2usize..=4,
        pick_seed in prop::array::uniform4(any::<u8>()),
    ) {
        let peers = build_peers(&raws, k, &pick_seed);

        let fix = StoreFixture::new("tomb");
        seed_store(&fix.store, &local);
        let rows0 = fix.store.load_sync_rows().unwrap();
        let cfg0 = fix.store.sync_config().unwrap();
        let out = merge_snapshots(DEV_LOCAL, &rows0, &cfg0, &[], &peers, &[], NOW_MS, false);
        assert_no_duplicate_plan_ids(&out.write)?;
        fix.store.apply_sync_merge(&out.write).unwrap();
        let stored = fix.store.load_sync_rows().unwrap();

        let limit = NOW_MS + MAX_CLOCK_SKEW_MS;

        struct FamilyInput {
            kind: &'static str,
            pool: Vec<String>,
            local_live: Vec<(String, i64, String)>,
            local_tombs: Vec<(String, i64, String)>,
            plan_up: Vec<(String, i64)>,
            stored_live: BTreeSet<String>,
            plan_tombs: BTreeSet<String>,
        }

        let fams = vec![
            FamilyInput {
                kind: "project",
                pool: PROJ_IDS.iter().map(|s| s.to_string()).collect(),
                local_live: rows0.projects.iter().map(|r| (r.project.id.clone(), r.updated_at, r.device_id.clone())).collect(),
                local_tombs: rows0.tombstones.iter().filter(|t| t.kind == "project").map(|t| (t.id.clone(), t.deleted_at, t.device_id.clone())).collect(),
                plan_up: out.write.upsert_projects.iter().map(|r| (r.project.id.clone(), r.updated_at)).collect(),
                stored_live: stored.projects.iter().map(|r| r.project.id.clone()).collect(),
                plan_tombs: out.write.upsert_tombstones.iter().filter(|t| t.kind == "project").map(|t| t.id.clone()).collect(),
            },
            FamilyInput {
                kind: "entry",
                pool: ENTRY_IDS.iter().map(|s| s.to_string()).collect(),
                local_live: rows0.entries.iter().map(|r| (r.entry.id.clone(), r.updated_at, r.device_id.clone())).collect(),
                local_tombs: rows0.tombstones.iter().filter(|t| t.kind == "entry").map(|t| (t.id.clone(), t.deleted_at, t.device_id.clone())).collect(),
                plan_up: out.write.upsert_entries.iter().map(|r| (r.entry.id.clone(), r.updated_at)).collect(),
                stored_live: stored.entries.iter().map(|r| r.entry.id.clone()).collect(),
                plan_tombs: out.write.upsert_tombstones.iter().filter(|t| t.kind == "entry").map(|t| t.id.clone()).collect(),
            },
            FamilyInput {
                kind: "source",
                pool: SRC_IDS.iter().map(|s| s.to_string()).collect(),
                local_live: rows0.sources.iter().map(|r| (r.source.id.clone(), r.updated_at, r.device_id.clone())).collect(),
                local_tombs: rows0.tombstones.iter().filter(|t| t.kind == "source").map(|t| (t.id.clone(), t.deleted_at, t.device_id.clone())).collect(),
                plan_up: out.write.upsert_sources.iter().map(|r| (r.source.id.clone(), r.updated_at)).collect(),
                stored_live: stored.sources.iter().map(|r| r.source.id.clone()).collect(),
                plan_tombs: out.write.upsert_tombstones.iter().filter(|t| t.kind == "source").map(|t| t.id.clone()).collect(),
            },
        ];


        for FamilyInput { kind, pool, local_live, local_tombs, plan_up, stored_live, plan_tombs } in fams {
            for id in &pool {
                let mut tombs: Vec<(i64, String)> = local_tombs
                    .iter()
                    .filter(|(tid, del, _)| tid == id && *del <= limit)
                    .map(|(_, del, dev)| (*del, dev.clone()))
                    .collect();
                let mut lives: Vec<(i64, String)> = local_live
                    .iter()
                    .filter(|(lid, up, _)| lid == id && *up <= limit)
                    .map(|(_, up, dev)| (*up, dev.clone()))
                    .collect();

                for env in &peers {
                    for t in env.tombstones.iter().filter(|t| &t.id == id && t.kind == kind && t.deleted_at <= limit) {
                        tombs.push((t.deleted_at, t.device_id.clone()));
                    }
                    match kind {
                        "project" => {
                            for p in env.projects.iter().filter(|p| &p.id == id && p.updated_at <= limit) {
                                lives.push((p.updated_at, p.device_id.clone()));
                            }
                        }
                        "entry" => {
                            for e in env.entries.iter().filter(|e| &e.id == id && e.updated_at <= limit) {
                                lives.push((e.updated_at, e.device_id.clone()));
                            }
                        }
                        _ => {
                            for s in env.sources.iter().filter(|s| &s.id == id && s.updated_at <= limit) {
                                lives.push((s.updated_at, s.device_id.clone()));
                            }
                        }
                    }
                }

                let best_tomb = tombs.into_iter().max_by(|a, b| a.cmp(b));
                let best_live = lives.into_iter().max_by(|a, b| a.cmp(b));
                let tomb_wins = match (&best_tomb, &best_live) {
                    (Some(t), Some(l)) => (t.0, t.1.as_str()) >= (l.0, l.1.as_str()),
                    (Some(_), None) => true,
                    (None, _) => false,
                };

                if tomb_wins {

                    let (t_ts, _) = best_tomb.unwrap();
                    // Any candidate version with updated_at <= deleted_at (and indeed
                    // any live candidate at all) never appears in upsert sets or store.
                    prop_assert!(
                        !plan_up.iter().any(|(uid, _)| uid == id),
                        "tombstone at {t_ts} won for {kind} {id}, but write plan upserts it"
                    );
                    prop_assert!(
                        !stored_live.contains(id),
                        "tombstone at {t_ts} won for {kind} {id}, but store holds a live record"
                    );
                    // Tombstone persisted in store or present in local surviving tombs:
                    prop_assert!(
                        stored.tombstones.iter().any(|t| &t.id == id && t.kind == kind && t.deleted_at == t_ts)
                            || local_tombs.iter().any(|(tid, td, _)| tid == id && *td == t_ts)
                            || plan_tombs.contains(id),
                        "winning tombstone at {t_ts} for {kind} {id} must survive merge"
                    );
                }
            }
        }
    }

    #[test]
    fn future_skewed_versions_lose_to_non_skewed_and_sync_when_only_version(
        proj_specs in prop::collection::vec(
            (0u8..3, -1_000_000i64..=0i64, 0i64..3_600_000i64, -500_000i64..=0i64),
            4,
        ),
        entry_specs in prop::collection::vec(
            (0u8..3, -1_000_000i64..=0i64, 0i64..3_600_000i64, -500_000i64..=0i64),
            8,
        ),
        src_specs in prop::collection::vec(
            (0u8..3, -1_000_000i64..=0i64, 0i64..3_600_000i64, -500_000i64..=0i64),
            3,
        ),
    ) {
        #[derive(Debug, Clone)]
        enum Expected {
            Live(i64, String),
            Tomb(i64), // expected winning deleted_at
            OnlySkew(i64, String),
        }

        let mut local = SyncRows::default();
        let mut p_env_a = Envelope {
            format_version: ENVELOPE_FORMAT_VERSION,
            device_id: PEER_DEVS[0].to_string(),
            published_at: NOW_MS,
            merged_through: 0,
            compacted_through: 0,
            projects: Vec::new(),
            entries: Vec::new(),
            sources: Vec::new(),
            tombstones: Vec::new(),
        };
        let mut p_env_b = p_env_a.clone();
        p_env_b.device_id = PEER_DEVS[1].to_string();

        let mut expected_p = BTreeMap::new();
        let mut expected_e = BTreeMap::new();
        let mut expected_s = BTreeMap::new();

        let ns_author = PEER_DEVS[3];
        for (kind, pool, specs, out_map) in [
            ("project", &PROJ_IDS[..], &proj_specs[..], &mut expected_p),
            ("entry", &ENTRY_IDS[..], &entry_specs[..], &mut expected_e),
            ("source", &SRC_IDS[..], &src_specs[..], &mut expected_s),
        ] {
            for (id, (mode, ns_off, delta, t_off)) in pool.iter().zip(specs.iter()) {
                let ns_ts = NOW_MS + ns_off; // <= NOW_MS: non-skewed candidate
                let skew_ts_a = NOW_MS + 2 * MAX_CLOCK_SKEW_MS + 1 + delta;
                let skew_ts_b = skew_ts_a + 37; // distinct positive skew deltas

                match kind {
                    "project" => {
                        p_env_a.projects.push(synced_proj(&proj_row(id, skew_ts_a, PEER_DEVS[0])));
                        p_env_b.projects.push(synced_proj(&proj_row(id, skew_ts_b, PEER_DEVS[1])));
                        if *mode != 1 {
                            local.projects.push(proj_row(id, ns_ts, ns_author));
                            p_env_a.projects.push(synced_proj(&proj_row(id, ns_ts - 5_000, PEER_DEVS[2])));
                        }
                    }
                    "entry" => {
                        p_env_a.entries.push(synced_entry(&entry_row(id, skew_ts_a, PEER_DEVS[0])));
                        p_env_b.entries.push(synced_entry(&entry_row(id, skew_ts_b, PEER_DEVS[1])));
                        if *mode != 1 {
                            local.entries.push(entry_row(id, ns_ts, ns_author));
                            p_env_a.entries.push(synced_entry(&entry_row(id, ns_ts - 5_000, PEER_DEVS[2])));
                        }
                    }
                    _ => {
                        p_env_a.sources.push(synced_src(&src_row(id, skew_ts_a, PEER_DEVS[0])));
                        p_env_b.sources.push(synced_src(&src_row(id, skew_ts_b, PEER_DEVS[1])));
                        if *mode != 1 {
                            local.sources.push(src_row(id, ns_ts, ns_author));
                            p_env_a.sources.push(synced_src(&src_row(id, ns_ts - 5_000, PEER_DEVS[2])));
                        }
                    }
                }

                match mode {
                    0 => {
                        out_map.insert(id.to_string(), Expected::Live(ns_ts, ns_author.to_string()));
                    }
                    1 => {
                        let best_skew_ts = skew_ts_a.max(skew_ts_b);
                        let best_skew_dev = if skew_ts_b >= skew_ts_a { PEER_DEVS[1] } else { PEER_DEVS[0] };
                        out_map.insert(id.to_string(), Expected::OnlySkew(best_skew_ts, best_skew_dev.to_string()));
                    }
                    _ => {
                        let del_ts = NOW_MS + t_off; // non-skewed tombstone
                        local.tombstones.push(tombstone(id, kind, del_ts, PEER_DEVS[2]));
                        if (del_ts, PEER_DEVS[2]) >= (ns_ts, ns_author) {
                            out_map.insert(id.to_string(), Expected::Tomb(del_ts));
                        } else {
                            out_map.insert(id.to_string(), Expected::Live(ns_ts, ns_author.to_string()));
                        }
                    }
                }
            }
        }

        for r in &mut local.sources {
            r.source.locator = format!("https://skew.example/{}", r.source.id);
        }
        for r in &mut p_env_a.sources {
            r.locator = format!("https://skew.example/{}", r.id);
        }
        for r in &mut p_env_b.sources {
            r.locator = format!("https://skew.example/{}", r.id);
        }
        let fix = StoreFixture::new("skew");
        seed_store(&fix.store, &local);
        let peers = [p_env_a, p_env_b];
        let limit = NOW_MS + MAX_CLOCK_SKEW_MS;

        for round in 0..2 {
            let rows = fix.store.load_sync_rows().unwrap();
            let cfg = fix.store.sync_config().unwrap();
            let prev = fix.store.sync_peers().unwrap();
            let out = merge_snapshots(DEV_LOCAL, &rows, &cfg, &prev, &peers, &[], NOW_MS, false);

            // Direct write-plan rule: for an id with a non-skewed winner, no
            // future-skewed version may be upserted over it.
            for (id, exp) in &expected_p {
                for u in out.write.upsert_projects.iter().filter(|u| &u.project.id == id) {
                    if matches!(exp, Expected::Live(..)) {
                        prop_assert!(u.updated_at <= limit, "skewed project version upserted over non-skewed");
                    }
                }
            }
            for (id, exp) in &expected_e {
                for u in out.write.upsert_entries.iter().filter(|u| &u.entry.id == id) {
                    if matches!(exp, Expected::Live(..)) {
                        prop_assert!(u.updated_at <= limit, "skewed entry version upserted over non-skewed");
                    }
                }
            }
            for (id, exp) in &expected_s {
                for u in out.write.upsert_sources.iter().filter(|u| &u.source.id == id) {
                    if matches!(exp, Expected::Live(..)) {
                        prop_assert!(u.updated_at <= limit, "skewed source version upserted over non-skewed");
                    }
                }
            }

            fix.store.apply_sync_merge(&out.write).unwrap();

            let stored = fix.store.load_sync_rows().unwrap();
            let journal = fix.store.sync_conflicts(true).unwrap();

            for (id, exp) in &expected_p {
                let found = stored.projects.iter().find(|p| &p.project.id == id);
                match exp {
                    Expected::Live(ts, dev) | Expected::OnlySkew(ts, dev) => {
                        let f = found.unwrap_or_else(|| panic!("expected live project {id} to be present"));
                        prop_assert_eq!(f.updated_at, *ts);
                        prop_assert_eq!(f.device_id.as_str(), dev.as_str());
                    }
                    Expected::Tomb(del_ts) => {
                        prop_assert!(found.is_none(), "tombstone winner for project {id} but record exists");
                        prop_assert!(stored.tombstones.iter().any(|t| &t.id == id && t.kind == "project" && t.deleted_at == *del_ts));
                    }
                }
            }
            for (id, exp) in &expected_e {
                let found = stored.entries.iter().find(|e| &e.entry.id == id);
                match exp {
                    Expected::Live(ts, dev) | Expected::OnlySkew(ts, dev) => {
                        let f = found.unwrap_or_else(|| panic!("expected live entry {id} to be present"));
                        prop_assert_eq!(f.updated_at, *ts);
                        prop_assert_eq!(f.device_id.as_str(), dev.as_str());
                    }
                    Expected::Tomb(del_ts) => {
                        prop_assert!(found.is_none(), "tombstone winner for entry {id} but record exists");
                        prop_assert!(stored.tombstones.iter().any(|t| &t.id == id && t.kind == "entry" && t.deleted_at == *del_ts));
                    }
                }
            }
            for (id, exp) in &expected_s {
                let found = stored.sources.iter().find(|s| &s.source.id == id);
                match exp {
                    Expected::Live(ts, dev) | Expected::OnlySkew(ts, dev) => {
                        let f = found.unwrap_or_else(|| panic!("expected live source {id} to be present"));
                        prop_assert_eq!(f.updated_at, *ts);
                        prop_assert_eq!(f.device_id.as_str(), dev.as_str());
                    }
                    Expected::Tomb(del_ts) => {
                        prop_assert!(found.is_none(), "tombstone winner for source {id} but record exists");
                        prop_assert!(stored.tombstones.iter().any(|t| &t.id == id && t.kind == "source" && t.deleted_at == *del_ts));
                    }
                }
            }

            // Losing future-skewed live versions from peers are journaled in the
            // local conflict journal (skew_losers_live / skew_losers_tomb), deduplicated
            // across repeated sync ticks by SQLite's UNIQUE constraint.
            for kind in ["project", "entry", "source"] {
                for env in &peers {
                    let skewed: Vec<(String, i64, String)> = match kind {
                        "project" => env.projects.iter().filter(|p| p.updated_at > limit).map(|p| (p.id.clone(), p.updated_at, p.device_id.clone())).collect(),
                        "entry" => env.entries.iter().filter(|e| e.updated_at > limit).map(|e| (e.id.clone(), e.updated_at, e.device_id.clone())).collect(),
                        _ => env.sources.iter().filter(|s| s.updated_at > limit).map(|s| (s.id.clone(), s.updated_at, s.device_id.clone())).collect(),
                    };
                    for (rid, uts, rdev) in skewed {
                        // The winner itself is never a conflict loser (skew_losers_live skips it).
                        let is_winner = match kind {
                            "project" => match expected_p.get(&rid) {
                                Some(Expected::Live(wts, wdev)) | Some(Expected::OnlySkew(wts, wdev)) => *wts == uts && wdev == &rdev,
                                _ => false,
                            },
                            "entry" => match expected_e.get(&rid) {
                                Some(Expected::Live(wts, wdev)) | Some(Expected::OnlySkew(wts, wdev)) => *wts == uts && wdev == &rdev,
                                _ => false,
                            },
                            _ => match expected_s.get(&rid) {
                                Some(Expected::Live(wts, wdev)) | Some(Expected::OnlySkew(wts, wdev)) => *wts == uts && wdev == &rdev,
                                _ => false,
                            },
                        };
                        if is_winner {
                            continue;
                        }
                        let journaled = journal.iter().any(|c| {
                            c.kind == kind
                                && c.record_id == rid
                                && c.loser_updated_at == uts
                                && c.loser_device_id == rdev
                        });
                        prop_assert!(
                            journaled,
                            "round {round}: expected skewed loser {kind} {rid} at {uts} from {rdev} in local conflict journal"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn tombstone_tie_breaks_on_device_id_at_equal_timestamps() {
    let id = ENTRY_IDS[0];
    let ts = NOW_MS - 10_000;
    let higher_dev = PEER_DEVS[3];
    let lower_dev = PEER_DEVS[0];

    // Equal (updated_at, deleted_at): higher device_id tombstone beats lower device_id live.
    let local = SyncRows {
        entries: vec![entry_row(id, ts, lower_dev)],
        ..Default::default()
    };
    let env = envelope_from_rows(
        PEER_DEVS[1],
        NOW_MS,
        0,
        &SyncRows {
            tombstones: vec![tombstone(id, "entry", ts, higher_dev)],
            ..Default::default()
        },
    );
    let out = merge_snapshots(
        DEV_LOCAL,
        &local,
        &SyncConfig::default(),
        &[],
        &[env],
        &[],
        NOW_MS,
        false,
    );
    assert!(
        out.write.upsert_entries.is_empty(),
        "higher-dev tombstone wins exact tie"
    );
    assert!(out.write.delete_entries.contains(&id.to_string()));

    // Reverse device order: live record with higher device_id survives same-ts tombstone.
    let local2 = SyncRows {
        entries: vec![entry_row(id, ts, higher_dev)],
        ..Default::default()
    };
    let env2 = envelope_from_rows(
        PEER_DEVS[1],
        NOW_MS,
        0,
        &SyncRows {
            tombstones: vec![tombstone(id, "entry", ts, lower_dev)],
            ..Default::default()
        },
    );
    let out2 = merge_snapshots(
        DEV_LOCAL,
        &local2,
        &SyncConfig::default(),
        &[],
        &[env2],
        &[],
        NOW_MS,
        false,
    );
    assert_eq!(
        out2.write.delete_entries.len(),
        0,
        "higher-dev live survives exact tie"
    );
    assert!(!out2.write.upsert_entries.iter().any(|e| e.updated_at != ts));
}
#[test]
fn winning_tombstones_prevent_resurrection_across_all_families_deterministic() {
    let now_ms = NOW_MS;
    // Local live p0, e0, s0 (updated_at NOW-1000) killed by peer tombstones at NOW-500.
    // Peer live versions of p1, e1, s1 (updated_at NOW-100) killed by local tombstones at NOW-50.
    let local = SyncRows {
        projects: vec![proj_row(PROJ_IDS[0], now_ms - 1_000, DEV_LOCAL)],
        entries: vec![entry_row(ENTRY_IDS[0], now_ms - 1_000, DEV_LOCAL)],
        sources: vec![src_row(SRC_IDS[0], now_ms - 1_000, DEV_LOCAL)],
        tombstones: vec![
            tombstone(PROJ_IDS[1], "project", now_ms - 50, DEV_LOCAL),
            tombstone(ENTRY_IDS[1], "entry", now_ms - 50, DEV_LOCAL),
            tombstone(SRC_IDS[1], "source", now_ms - 50, DEV_LOCAL),
        ],
    };
    let mut peer_rows = SyncRows {
        entries: vec![entry_row(ENTRY_IDS[1], now_ms - 100, PEER_DEVS[2])],
        sources: vec![src_row(SRC_IDS[1], now_ms - 100, PEER_DEVS[2])],
        tombstones: vec![
            tombstone(PROJ_IDS[0], "project", now_ms - 500, PEER_DEVS[3]),
            tombstone(ENTRY_IDS[0], "entry", now_ms - 500, PEER_DEVS[3]),
            tombstone(SRC_IDS[0], "source", now_ms - 500, PEER_DEVS[3]),
        ],
        ..Default::default()
    };
    peer_rows
        .projects
        .push(proj_row(PROJ_IDS[1], now_ms - 100, PEER_DEVS[2]));
    let env = envelope_from_rows(PEER_DEVS[0], now_ms, 0, &peer_rows);

    let fix = StoreFixture::new("tomb-deterministic");
    seed_store(&fix.store, &local);
    let rows0 = fix.store.load_sync_rows().unwrap();
    let out = merge_snapshots(
        DEV_LOCAL,
        &rows0,
        &SyncConfig::default(),
        &[],
        &[env],
        &[],
        now_ms,
        false,
    );
    assert_no_duplicate_plan_ids(&out.write).unwrap();
    assert!(out.write.upsert_projects.is_empty());
    assert!(out.write.upsert_entries.is_empty());
    assert!(out.write.upsert_sources.is_empty());
    fix.store.apply_sync_merge(&out.write).unwrap();
    let stored = fix.store.load_sync_rows().unwrap();
    assert!(
        stored.projects.is_empty(),
        "deleted project p0/p1 not live: {:?}",
        stored.projects
    );
    assert!(stored.entries.is_empty(), "deleted entries not live");
    assert!(stored.sources.is_empty(), "deleted sources not live");
    assert_eq!(stored.tombstones.len(), 6, "all six tombstones survive");
}
