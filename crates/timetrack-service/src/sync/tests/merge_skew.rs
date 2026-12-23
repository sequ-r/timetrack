/* service/sync/merge_skew_tests.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Clock-skew merge precedence, conflict-journal idempotency and two-service
//! convergence tests (#213, ADR 0020). Kept outside `merge.rs` so its non-test
//! module line count stays within its bound.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

use timetrack_core::{Entry, EntrySource, Project};
use timetrack_proto::socket::{Request, SocketClient};
use timetrack_store::{
    EntryRow, ExternalSource, ExternalSourceRow, ProjectRow, SqliteStore, SyncConfig,
    SyncMergeWrite, SyncRows, Tombstone,
};

use super::envelope::{
    ENVELOPE_FORMAT_VERSION, Envelope, SyncedEntry, SyncedProject, SyncedSource, SyncedTombstone,
};
use super::folder::publish_envelope;
use super::key::load_sync_key;
use super::merge::{ConflictPayload, MAX_CLOCK_SKEW_MS, build_envelope, merge_snapshots};
use crate::credentials::FakeCredentialStore;

const NOW: i64 = 1_700_000_000_000;
const DAY_MS: i64 = 86_400_000;
const DEV_LOCAL: &str = "0123456789abcdef0123456789abcdef";
const DEV_PEER: &str = "fedcba9876543210fedcba9876543210";
const DEV_PEER2: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const DEV_GONE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const PROJ_ID: &str = "11111111-1111-4111-8111-111111111111";
const ENTRY_ID: &str = "22222222-2222-4222-8222-222222222222";
const SRC_ID: &str = "33333333-3333-4333-8333-333333333333";

fn short(id: &str) -> &str {
    &id[..8]
}

fn temp_root(tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let dir = std::env::temp_dir().join(format!(
        "tt-skew-{tag}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn open_store(dir: &Path) -> SqliteStore {
    SqliteStore::open_at(&dir.join("store.json")).unwrap()
}

fn proj_row(name: &str, updated_at: i64, dev: &str) -> ProjectRow {
    ProjectRow {
        project: Project {
            id: PROJ_ID.into(),
            name: name.into(),
            colour: None,
            archived: false,
        },
        created_at: NOW - 120_000,
        updated_at,
        device_id: dev.into(),
    }
}

fn entry_row(id: &str, desc: &str, updated_at: i64, dev: &str) -> EntryRow {
    EntryRow {
        entry: Entry {
            id: id.into(),
            project_id: PROJ_ID.into(),
            description: desc.into(),
            started_at: NOW - 120_000,
            ended_at: NOW - 60_000,
            source: EntrySource::Manual,
            note: None,
        },
        external_source_id: None,
        external_uid: None,
        external_started_at: None,
        created_at: NOW - 120_000,
        updated_at,
        device_id: dev.into(),
    }
}

fn src_row(label: &str, updated_at: i64, dev: &str) -> ExternalSourceRow {
    ExternalSourceRow {
        source: ExternalSource {
            id: SRC_ID.into(),
            kind: "caldav".into(),
            locator: "https://cal.example/work/".into(),
            project_id: Some(PROJ_ID.into()),
            label: label.into(),
            cred_ref: None,
            cred_username: None,
        },
        created_at: NOW - 120_000,
        updated_at,
        device_id: dev.into(),
    }
}

fn local_rows() -> SyncRows {
    SyncRows {
        projects: vec![proj_row("Client", NOW - 60_000, DEV_LOCAL)],
        entries: vec![entry_row(
            ENTRY_ID,
            "present-day local edit",
            NOW - 60_000,
            DEV_LOCAL,
        )],
        sources: vec![src_row("Local Cal", NOW - 60_000, DEV_LOCAL)],
        tombstones: Vec::new(),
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

fn envelope_from(dev: &str, published_at: i64, rows: &SyncRows) -> Envelope {
    Envelope {
        format_version: ENVELOPE_FORMAT_VERSION,
        device_id: dev.into(),
        published_at,
        merged_through: 0,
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

fn run_merge(local: &SyncRows, envelopes: &[Envelope], now_ms: i64) -> super::merge::MergeOutcome {
    run_merge_for(DEV_LOCAL, local, envelopes, now_ms)
}

fn run_merge_for(
    self_dev: &str,
    local: &SyncRows,
    envelopes: &[Envelope],
    now_ms: i64,
) -> super::merge::MergeOutcome {
    merge_snapshots(
        self_dev,
        local,
        &SyncConfig::default(),
        &[],
        envelopes,
        &[],
        now_ms,
        false,
    )
}

#[test]
fn skew_constant_is_ten_minutes_and_boundary_is_strict() {
    assert_eq!(MAX_CLOCK_SKEW_MS, 10 * 60 * 1000);
    let local = local_rows();
    // Exactly at the bound: non-skewed, so a newer peer edit at the bound wins LWW.
    let edge_ok = envelope_from(
        DEV_PEER,
        NOW,
        &SyncRows {
            entries: vec![entry_row(
                ENTRY_ID,
                "at bound",
                NOW + MAX_CLOCK_SKEW_MS,
                DEV_PEER,
            )],
            ..Default::default()
        },
    );
    let out = run_merge(&local, &[edge_ok], NOW);
    assert!(
        out.warnings.is_empty(),
        "no skew warning at exact bound: {:?}",
        out.warnings
    );
    assert_eq!(out.write.upsert_entries[0].entry.description, "at bound");

    // One millisecond past the bound: future-skewed, local present-day version wins.
    let edge_over = envelope_from(
        DEV_PEER,
        NOW,
        &SyncRows {
            entries: vec![entry_row(
                ENTRY_ID,
                "over bound",
                NOW + MAX_CLOCK_SKEW_MS + 1,
                DEV_PEER,
            )],
            ..Default::default()
        },
    );
    let out = run_merge(&local, &[edge_over], NOW);
    assert!(out.write.upsert_entries.is_empty());
    assert!(out.write.delete_entries.is_empty());
    assert_eq!(out.new_conflicts, 1);
    assert!(!out.warnings.is_empty());
}

#[test]
fn future_peer_edit_cannot_clobber_present_day_local_edit_and_reaches_sqlite_journal() {
    let dir = temp_root("future-clobber");
    let store = open_store(&dir);
    let local = local_rows();
    seed_store(&store, &local);
    let far = NOW + 365 * DAY_MS;
    let env = envelope_from(
        DEV_PEER,
        NOW,
        &SyncRows {
            entries: vec![entry_row(ENTRY_ID, "skewed future edit", far, DEV_PEER)],
            ..Default::default()
        },
    );

    let out = run_merge(&local, std::slice::from_ref(&env), NOW);
    assert!(out.write.delete_entries.is_empty());
    assert!(
        out.write.upsert_entries.is_empty(),
        "local winner already matches store"
    );
    assert_eq!(out.new_conflicts, 1);
    let c = &out.write.new_conflicts[0];
    assert_eq!(c.kind, "entry");
    assert_eq!(c.record_id, ENTRY_ID);
    assert_eq!(c.loser_updated_at, far);
    assert_eq!(c.loser_device_id, DEV_PEER);
    assert_eq!(c.winner_updated_at, NOW - 60_000);
    assert_eq!(c.winner_device_id, DEV_LOCAL);
    assert!(
        ConflictPayload::from_json(&c.loser_payload)
            .unwrap()
            .summary()
            .contains("skewed future edit")
    );
    assert!(matches!(
        ConflictPayload::from_json(&c.loser_payload).unwrap(),
        ConflictPayload::Entry { ref description, .. } if description == "skewed future edit"
    ));
    assert!(out.warnings.iter().any(|w| w.contains(short(ENTRY_ID))
        && w.contains(short(DEV_PEER))
        && w.contains("in the future")
        && w.contains("kept non-skewed version")));
    // Skew warnings live in outcome.warnings -> last_error, NOT peer_warnings:
    // watermark and peer-row tracking must still advance.
    assert_eq!(out.write.merged_through, Some(NOW));
    assert_eq!(out.write.upsert_peers.len(), 1);
    assert_eq!(out.write.last_error, Some(Some(out.warnings.join("; "))));

    store.apply_sync_merge(&out.write).unwrap();
    let stored = store.load_sync_rows().unwrap();
    assert_eq!(stored.entries.len(), 1);
    assert_eq!(
        stored.entries[0].entry.description,
        "present-day local edit"
    );
    assert_eq!(stored.entries[0].updated_at, NOW - 60_000);
    let journal = store.sync_conflicts(false).unwrap();
    assert_eq!(journal.len(), 1);
    assert_eq!(journal[0].loser_device_id, DEV_PEER);
    assert!(
        super::merge::summarize_conflict_payload(&journal[0].loser_payload)
            .contains("skewed future edit")
    );
    assert_eq!(store.sync_config().unwrap().merged_through, NOW);
    assert!(store.sync_config().unwrap().last_error.is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn lock_in_broken_for_subsequent_realtime_edit_in_pure_merge_and_warnings_bounded() {
    let local = SyncRows {
        projects: vec![proj_row("Client", NOW - 60_000, DEV_LOCAL)],
        entries: vec![entry_row(
            ENTRY_ID,
            "local at now-60s",
            NOW - 60_000,
            DEV_LOCAL,
        )],
        ..Default::default()
    };
    let skew_ts = NOW + 365 * DAY_MS;
    let env = envelope_from(
        DEV_PEER,
        NOW,
        &SyncRows {
            entries: vec![entry_row(ENTRY_ID, "skewed far future", skew_ts, DEV_PEER)],
            ..Default::default()
        },
    );
    let first = run_merge(&local, std::slice::from_ref(&env), NOW);
    assert!(first.write.upsert_entries.is_empty());
    assert!(first.write.delete_entries.is_empty());

    // Subsequent real-time local edit stamped now + 1s (still inside window) wins
    // even while the skewed peer envelope remains unchanged in the folder.
    let edited_local = SyncRows {
        projects: local.projects.clone(),
        entries: vec![entry_row(
            ENTRY_ID,
            "real-time follow-up",
            NOW + 1_000,
            DEV_LOCAL,
        )],
        ..Default::default()
    };
    let second = run_merge(&edited_local, &[env], NOW + 2_000);
    assert_eq!(
        second.write.upsert_entries.len(),
        0,
        "local store already has follow-up edit"
    );
    assert!(second.write.delete_entries.is_empty());
    let repub = build_envelope(
        DEV_LOCAL,
        &edited_local,
        &SyncConfig::default(),
        NOW + 3_000,
    );
    let peer_sees = merge_snapshots(
        DEV_PEER2,
        &SyncRows::default(),
        &SyncConfig::default(),
        &[],
        &[repub],
        &[],
        NOW + 3_000,
        false,
    );
    assert_eq!(
        peer_sees.write.upsert_entries[0].entry.description,
        "real-time follow-up"
    );

    // Bounded warnings even with many distinct skewed records.
    let mut many_env = envelope_from(DEV_PEER, NOW, &SyncRows::default());
    let mut many_local = SyncRows {
        projects: local.projects,
        ..Default::default()
    };
    for i in 0..20 {
        let id = format!("entry-{i:04}-aaaa-bbbb-cccc");
        many_local
            .entries
            .push(entry_row(&id, "local", NOW - 1_000, DEV_LOCAL));
        many_env.entries.push(synced_entry(&entry_row(
            &id,
            "skewed",
            NOW + 2 * DAY_MS,
            DEV_PEER,
        )));
    }
    let out_many = run_merge(&many_local, &[many_env], NOW);
    assert!(
        out_many.warnings.len() <= 5,
        "warnings bounded: {}",
        out_many.warnings.len()
    );
    assert_eq!(out_many.write.new_conflicts.len(), 20);
}

#[test]
fn skew_precedence_applies_to_projects_and_sources_and_skewed_losers_reach_journal() {
    let dir = temp_root("proj-src-skew");
    let store = open_store(&dir);
    let local = local_rows();
    seed_store(&store, &local);
    let mut env = envelope_from(
        DEV_PEER,
        NOW,
        &SyncRows {
            projects: vec![proj_row(
                "Skewed Project Name",
                NOW + 2 * 3_600_000,
                DEV_PEER,
            )],
            sources: vec![src_row(
                "Skewed Source Label",
                NOW + 2 * 3_600_000,
                DEV_PEER,
            )],
            ..Default::default()
        },
    );
    env.merged_through = 0;
    let out = run_merge(&local, std::slice::from_ref(&env), NOW);
    assert!(out.write.upsert_projects.is_empty());
    assert!(out.write.upsert_sources.is_empty());
    assert!(out.write.delete_projects.is_empty());
    assert!(out.write.delete_sources.is_empty());
    assert_eq!(out.new_conflicts, 2);
    assert!(
        out.write
            .new_conflicts
            .iter()
            .any(|c| c.kind == "project" && c.record_id == PROJ_ID)
    );
    assert!(
        out.write
            .new_conflicts
            .iter()
            .any(|c| c.kind == "source" && c.record_id == SRC_ID)
    );

    store.apply_sync_merge(&out.write).unwrap();
    let stored = store.load_sync_rows().unwrap();
    assert_eq!(
        stored
            .projects
            .iter()
            .find(|p| p.project.id == PROJ_ID)
            .unwrap()
            .project
            .name,
        "Client"
    );
    assert_eq!(
        stored
            .sources
            .iter()
            .find(|s| s.source.id == SRC_ID)
            .unwrap()
            .source
            .label,
        "Local Cal"
    );
    assert_eq!(store.sync_conflicts(false).unwrap().len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn brand_new_records_on_skewed_peers_still_sync_across_families() {
    let dir = temp_root("brand-new-skew");
    let store = open_store(&dir);
    let local = SyncRows {
        projects: vec![proj_row("Client", NOW - 60_000, DEV_LOCAL)],
        ..Default::default()
    };
    seed_store(&store, &local);
    let new_entry_id = "55555555-5555-4555-8555-555555555555";
    let new_src_id = "66666666-6666-4666-8666-666666666666";
    let mut new_src = src_row("Skewed New Cal", NOW + 3_600_000, DEV_PEER);
    new_src.source.id = new_src_id.into();
    new_src.source.locator = "https://cal.example/other/".into();
    let peer_rows = SyncRows {
        projects: Vec::new(),
        entries: vec![entry_row(
            new_entry_id,
            "new entry from +1h clock",
            NOW + 3_600_000,
            DEV_PEER,
        )],
        sources: vec![new_src],
        tombstones: Vec::new(),
    };
    let env = envelope_from(DEV_PEER, NOW, &peer_rows);
    let out = run_merge(&local, std::slice::from_ref(&env), NOW);
    assert_eq!(out.write.upsert_entries.len(), 1);
    assert_eq!(out.write.upsert_entries[0].entry.id, new_entry_id);
    assert_eq!(out.write.upsert_sources.len(), 1);
    assert_eq!(out.write.upsert_sources[0].source.id, new_src_id);
    assert!(out.write.delete_entries.is_empty());
    assert!(out.write.delete_sources.is_empty());
    assert_eq!(
        out.new_conflicts, 0,
        "brand-new record has no competing loser"
    );
    assert!(
        out.warnings
            .iter()
            .any(|w| w.contains("new future-dated record"))
    );

    store.apply_sync_merge(&out.write).unwrap();
    let after = store.load_sync_rows().unwrap();
    assert!(
        after.entries.iter().any(
            |e| e.entry.id == new_entry_id && e.entry.description == "new entry from +1h clock"
        )
    );
    assert!(after.sources.iter().any(|s| s.source.id == new_src_id));

    // Republished by this device, a third device converges on the new records too.
    let cfg = store.sync_config().unwrap();
    let repub = build_envelope(DEV_LOCAL, &after, &cfg, NOW + 1_000);
    let third = run_merge_for(DEV_PEER2, &SyncRows::default(), &[repub], NOW + 1_000);
    assert!(
        third
            .write
            .upsert_entries
            .iter()
            .any(|e| e.entry.id == new_entry_id)
    );
    assert!(
        third
            .write
            .upsert_sources
            .iter()
            .any(|s| s.source.id == new_src_id)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn skew_within_window_obeys_normal_lww() {
    let mut local = local_rows();
    local.entries[0].updated_at = NOW;
    local.projects[0].updated_at = NOW;
    local.sources[0].updated_at = NOW;
    let peer_rows = SyncRows {
        projects: vec![proj_row("Peer 2m Project", NOW + 120_000, DEV_PEER)],
        entries: vec![entry_row(
            ENTRY_ID,
            "peer 2m ahead",
            NOW + 120_000,
            DEV_PEER,
        )],
        sources: vec![src_row("Peer 2m Source", NOW + 120_000, DEV_PEER)],
        tombstones: Vec::new(),
    };
    let out = run_merge(&local, &[envelope_from(DEV_PEER, NOW, &peer_rows)], NOW);
    assert_eq!(
        out.write.upsert_entries[0].entry.description,
        "peer 2m ahead"
    );
    assert_eq!(out.write.upsert_projects[0].project.name, "Peer 2m Project");
    assert_eq!(out.write.upsert_sources[0].source.label, "Peer 2m Source");
    assert!(
        out.warnings.is_empty(),
        "within-window LWW emits no skew warnings"
    );

    // Tombstone 2 minutes ahead also wins normally over local live edit at now.
    let mut tomb_env = envelope_from(DEV_PEER, NOW, &SyncRows::default());
    tomb_env.tombstones.push(SyncedTombstone {
        id: ENTRY_ID.into(),
        kind: "entry".into(),
        deleted_at: NOW + 120_000,
        device_id: DEV_PEER.into(),
    });
    let out_t = run_merge(&local, &[tomb_env], NOW);
    assert!(out_t.write.delete_entries.contains(&ENTRY_ID.to_string()));
    assert!(
        out_t
            .write
            .upsert_tombstones
            .iter()
            .any(|t| t.id == ENTRY_ID && t.deleted_at == NOW + 120_000)
    );
}

#[test]
fn backward_local_clock_jump_never_deletes_local_records() {
    let skew_ts = NOW + 3_600_000;
    let local = SyncRows {
        projects: vec![proj_row("Local Project Skewed", skew_ts, DEV_LOCAL)],
        entries: vec![entry_row(ENTRY_ID, "local skewed live", skew_ts, DEV_LOCAL)],
        sources: vec![src_row("Local Src Skewed", skew_ts, DEV_LOCAL)],
        tombstones: Vec::new(),
    };

    // (a) Peer has no record/tombstone for these ids: local versions survive unchanged.
    let dir = temp_root("backward-a");
    let store = open_store(&dir);
    seed_store(&store, &local);
    let empty_peer = envelope_from(DEV_PEER, NOW, &SyncRows::default());
    let out_a = run_merge(&local, &[empty_peer], NOW);
    assert!(out_a.write.delete_projects.is_empty());
    assert!(out_a.write.delete_entries.is_empty());
    assert!(out_a.write.delete_sources.is_empty());
    store.apply_sync_merge(&out_a.write).unwrap();
    let after_a = store.load_sync_rows().unwrap();
    assert!(
        after_a
            .projects
            .iter()
            .any(|p| p.project.id == PROJ_ID && p.updated_at == skew_ts)
    );
    assert!(
        after_a
            .entries
            .iter()
            .any(|e| e.entry.id == ENTRY_ID && e.updated_at == skew_ts)
    );
    assert!(
        after_a
            .sources
            .iter()
            .any(|s| s.source.id == SRC_ID && s.updated_at == skew_ts)
    );
    let _ = std::fs::remove_dir_all(&dir);

    // (b) Peer has a non-skewed tombstone at now - 10s: local skewed live rows are NOT deleted.
    let dir = temp_root("backward-tomb");
    let store = open_store(&dir);
    seed_store(&store, &local);
    let mut peer_tomb = envelope_from(DEV_PEER, NOW, &SyncRows::default());
    for (id, kind) in [
        (PROJ_ID, "project"),
        (ENTRY_ID, "entry"),
        (SRC_ID, "source"),
    ] {
        peer_tomb.tombstones.push(SyncedTombstone {
            id: id.into(),
            kind: kind.into(),
            deleted_at: NOW - 10_000,
            device_id: DEV_PEER.into(),
        });
    }
    let out_b = run_merge(&local, &[peer_tomb], NOW);
    assert!(out_b.write.delete_projects.is_empty());
    assert!(out_b.write.delete_entries.is_empty());
    assert!(out_b.write.delete_sources.is_empty());
    assert!(
        out_b.write.upsert_tombstones.is_empty(),
        "losing tombstones are not adopted"
    );
    store.apply_sync_merge(&out_b.write).unwrap();
    let after_b = store.load_sync_rows().unwrap();
    assert_eq!(after_b.projects.len(), local.projects.len());
    assert!(after_b.projects.iter().any(|p| p.project.id == PROJ_ID
        && p.project.name == "Local Project Skewed"
        && p.updated_at == skew_ts));
    assert!(after_b.entries.iter().any(|e| e.entry.id == ENTRY_ID
        && e.entry.description == "local skewed live"
        && e.updated_at == skew_ts));
    assert!(after_b.sources.iter().any(|s| s.source.id == SRC_ID));
    assert!(!after_b.tombstones.iter().any(|t| t.id == ENTRY_ID));
    let _ = std::fs::remove_dir_all(&dir);

    // (c) Peer has an older non-skewed live record: local row is NOT deleted (upserted to non-skewed winner, local version journaled).
    let local_older = SyncRows {
        entries: vec![entry_row(
            ENTRY_ID,
            "local clock was ahead",
            skew_ts,
            DEV_LOCAL,
        )],
        ..Default::default()
    };
    let peer_older = envelope_from(
        DEV_PEER,
        NOW,
        &SyncRows {
            entries: vec![entry_row(
                ENTRY_ID,
                "peer present-day older",
                NOW - 30_000,
                DEV_PEER,
            )],
            ..Default::default()
        },
    );
    let out_c = run_merge(&local_older, &[peer_older], NOW);
    assert!(out_c.write.delete_entries.is_empty());
    assert!(
        out_c
            .write
            .upsert_entries
            .iter()
            .any(|e| e.entry.id == ENTRY_ID && e.entry.description == "peer present-day older")
    );
    assert!(
        out_c
            .write
            .new_conflicts
            .iter()
            .any(|c| c.record_id == ENTRY_ID
                && c.loser_updated_at == skew_ts
                && c.loser_device_id == DEV_LOCAL)
    );
}

#[test]
fn far_future_tombstone_cannot_wipe_live_records_and_never_compacts_early() {
    let dir = temp_root("far-tomb");
    let store = open_store(&dir);
    let local = local_rows();
    seed_store(&store, &local);
    let mut env = envelope_from(DEV_PEER, NOW, &SyncRows::default());
    for (id, kind) in [
        (PROJ_ID, "project"),
        (ENTRY_ID, "entry"),
        (SRC_ID, "source"),
    ] {
        env.tombstones.push(SyncedTombstone {
            id: id.into(),
            kind: kind.into(),
            deleted_at: NOW + 365 * DAY_MS,
            device_id: DEV_PEER.into(),
        });
    }
    let out = run_merge(&local, std::slice::from_ref(&env), NOW);
    assert!(out.write.delete_projects.is_empty());
    assert!(out.write.delete_entries.is_empty());
    assert!(out.write.delete_sources.is_empty());
    assert!(out.write.upsert_tombstones.is_empty());
    assert_eq!(out.compacted_tombstones, 0);
    assert!(
        out.warnings
            .iter()
            .any(|w| w.contains("tombstone") && w.contains("in the future"))
    );

    store.apply_sync_merge(&out.write).unwrap();
    let after = store.load_sync_rows().unwrap();
    assert!(
        after.projects.iter().any(|p| p.project.id == PROJ_ID),
        "local project survives"
    );
    assert!(
        after
            .entries
            .iter()
            .any(|e| e.entry.id == ENTRY_ID && e.entry.description == "present-day local edit")
    );
    assert!(after.sources.iter().any(|s| s.source.id == SRC_ID));
    assert!(
        after.tombstones.is_empty(),
        "far-future tombstones never persisted locally"
    );
    let _ = std::fs::remove_dir_all(&dir);

    // Non-skewed tombstone beats future-skewed peer resurrection; skewed live payload is preserved.
    let local_tomb = SyncRows {
        tombstones: vec![Tombstone {
            id: ENTRY_ID.into(),
            kind: "entry".into(),
            deleted_at: NOW - 10_000,
            device_id: DEV_LOCAL.into(),
        }],
        ..Default::default()
    };
    let res_env = envelope_from(
        DEV_PEER,
        NOW,
        &SyncRows {
            entries: vec![entry_row(
                ENTRY_ID,
                "skewed resurrection attempt",
                NOW + 2 * 3_600_000,
                DEV_PEER,
            )],
            ..Default::default()
        },
    );
    let out_r = run_merge(&local_tomb, &[res_env], NOW);
    assert!(
        out_r.write.upsert_entries.is_empty(),
        "skewed edit must not resurrect"
    );
    assert!(
        out_r.write.upsert_tombstones.is_empty(),
        "same local non-skewed tombstone stays"
    );
    assert!(out_r.write.delete_tombstones.is_empty());
    assert!(
        out_r
            .write
            .new_conflicts
            .iter()
            .any(|c| c.record_id == ENTRY_ID && c.loser_updated_at == NOW + 2 * 3_600_000)
    );

    // Compaction does not purge far-future tombstones early: peer watermark well past now still skips them.
    let mut local_with_far_tomb = SyncRows::default();
    local_with_far_tomb.tombstones.push(Tombstone {
        id: ENTRY_ID.into(),
        kind: "entry".into(),
        deleted_at: NOW + 365 * DAY_MS,
        device_id: DEV_PEER.into(),
    });
    let peer_ahead = Envelope {
        merged_through: NOW + 400 * DAY_MS,
        compacted_through: 0,
        ..envelope_from(DEV_PEER, NOW, &SyncRows::default())
    };
    let out_c = run_merge(&local_with_far_tomb, &[peer_ahead], NOW);
    assert_eq!(out_c.compacted_tombstones, 0);
    assert!(
        !out_c
            .write
            .delete_tombstones
            .iter()
            .any(|(id, _)| id == ENTRY_ID)
    );
}

#[test]
fn repeated_sync_ticks_keep_conflict_journal_idempotent_and_bounded() {
    let dir = temp_root("idempotent");
    let store = open_store(&dir);
    store.set_sync_folder("/tmp/sync-test").unwrap();
    let local = SyncRows {
        projects: vec![proj_row("Client", NOW - 60_000, DEV_LOCAL)],
        entries: vec![entry_row(
            ENTRY_ID,
            "present-day local edit",
            NOW - 60_000,
            DEV_LOCAL,
        )],
        ..Default::default()
    };
    seed_store(&store, &local);
    let far = NOW + 365 * DAY_MS;
    let env = envelope_from(
        DEV_PEER,
        NOW,
        &SyncRows {
            entries: vec![entry_row(ENTRY_ID, "skewed loser", far, DEV_PEER)],
            ..Default::default()
        },
    );

    let mut last_err_len = 0;
    for tick in 0..5i64 {
        let now = NOW + tick * 60_000;
        let rows = store.load_sync_rows().unwrap();
        let cfg = store.sync_config().unwrap();
        let prev = store.sync_peers().unwrap();
        let out = merge_snapshots(
            DEV_LOCAL,
            &rows,
            &cfg,
            &prev,
            std::slice::from_ref(&env),
            &[],
            now,
            false,
        );
        store.apply_sync_merge(&out.write).unwrap();
        assert_eq!(
            store.sync_conflicts(false).unwrap().len(),
            1,
            "tick {tick} unresolved count stable"
        );
        assert_eq!(
            store.sync_conflicts(true).unwrap().len(),
            1,
            "tick {tick} total count stable"
        );
        let after = store.load_sync_rows().unwrap();
        assert_eq!(
            after
                .entries
                .iter()
                .find(|e| e.entry.id == ENTRY_ID)
                .unwrap()
                .entry
                .description,
            "present-day local edit"
        );
        let cfg_after = store.sync_config().unwrap();
        assert_eq!(
            cfg_after.merged_through, NOW,
            "watermark unaffected by skew warnings"
        );
        let err = cfg_after.last_error.unwrap();
        assert!(err.contains(short(DEV_PEER)) && err.contains(short(ENTRY_ID)));
        if tick > 0 {
            assert_eq!(
                err.len(),
                last_err_len,
                "last_error size bounded across ticks"
            );
        }
        last_err_len = err.len();
    }

    // Two distinct skewed losing versions each get one row, still idempotent per version.
    let mut env2 = envelope_from(
        DEV_PEER2,
        NOW + 300_000,
        &SyncRows {
            entries: vec![entry_row(
                ENTRY_ID,
                "second skewed loser",
                far + 60_000,
                DEV_PEER2,
            )],
            ..Default::default()
        },
    );
    env2.merged_through = 0;
    for tick in 0..3i64 {
        let now = NOW + (5 + tick) * 60_000;
        let rows = store.load_sync_rows().unwrap();
        let cfg = store.sync_config().unwrap();
        let prev = store.sync_peers().unwrap();
        let out = merge_snapshots(
            DEV_LOCAL,
            &rows,
            &cfg,
            &prev,
            &[env.clone(), env2.clone()],
            &[],
            now,
            false,
        );
        store.apply_sync_merge(&out.write).unwrap();
        assert_eq!(
            store.sync_conflicts(false).unwrap().len(),
            2,
            "bounded once per distinct losing version"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn skew_warnings_do_not_block_peer_cleanup_watermarks_or_compaction() {
    let local = local_rows();
    let prev_peers = vec![
        timetrack_store::SyncPeerRow {
            device_id: DEV_GONE.into(),
            last_published_at: NOW - 10_000,
            last_merged_through: NOW - 10_000,
            last_seen_at: NOW - 10_000,
            quarantined: false,
            last_warning: None,
        },
        timetrack_store::SyncPeerRow {
            device_id: DEV_PEER.into(),
            last_published_at: NOW - 5_000,
            last_merged_through: NOW - 5_000,
            last_seen_at: NOW - 5_000,
            quarantined: false,
            last_warning: None,
        },
    ];
    let env = envelope_from(
        DEV_PEER,
        NOW + 1_000,
        &SyncRows {
            entries: vec![entry_row(
                ENTRY_ID,
                "skewed peer edit",
                NOW + 2 * 3_600_000,
                DEV_PEER,
            )],
            ..Default::default()
        },
    );
    let cfg = SyncConfig {
        merged_through: NOW - 20_000,
        ..Default::default()
    };
    let out = merge_snapshots(
        DEV_LOCAL,
        &local,
        &cfg,
        &prev_peers,
        std::slice::from_ref(&env),
        &[],
        NOW,
        false,
    );
    assert!(!out.warnings.is_empty(), "skew warning present");
    assert!(
        out.write.delete_peers.contains(&DEV_GONE.to_string()),
        "absent peer removed despite outcome.warnings"
    );
    assert_eq!(
        out.write.merged_through,
        Some(NOW + 1_000),
        "watermark advances despite outcome.warnings"
    );
    assert_eq!(out.write.delete_entries.len(), 0);

    // Control: non-empty peer_warnings parameter still gates peer cleanup/watermarks as designed.
    let pw = vec!["corrupt peer file".to_string()];
    let out_pw = merge_snapshots(
        DEV_LOCAL,
        &local,
        &cfg,
        &prev_peers,
        std::slice::from_ref(&env),
        &pw,
        NOW,
        false,
    );
    assert!(!out_pw.write.delete_peers.contains(&DEV_GONE.to_string()));
    assert_eq!(out_pw.write.merged_through, None);
}

#[test]
fn skew_precedence_preserves_local_records_in_repair_mode() {
    // Local clock jumped backward (local updated_at +1h); repair_mode with an active
    // peer that knows this id must not delete the local live row.
    let local = SyncRows {
        projects: vec![proj_row("Client", NOW - 60_000, DEV_LOCAL)],
        entries: vec![entry_row(
            ENTRY_ID,
            "local during clock jump",
            NOW + 3_600_000,
            DEV_LOCAL,
        )],
        ..Default::default()
    };
    let mut env = envelope_from(
        DEV_PEER,
        NOW,
        &SyncRows {
            projects: vec![proj_row("Client", NOW - 60_000, DEV_LOCAL)],
            entries: vec![entry_row(
                ENTRY_ID,
                "peer older copy",
                NOW - 50_000,
                DEV_PEER,
            )],
            ..Default::default()
        },
    );
    env.merged_through = NOW - 50_000;
    let cfg = SyncConfig {
        needs_repair: true,
        ..Default::default()
    };
    let out = merge_snapshots(
        DEV_LOCAL,
        &local,
        &cfg,
        &[],
        std::slice::from_ref(&env),
        &[],
        NOW,
        true,
    );
    assert!(!out.write.delete_entries.contains(&ENTRY_ID.to_string()));
    assert!(out.write.needs_repair == Some(false));
}

struct TestNode {
    _svc: Arc<crate::interface::EntryService>,
    client: SocketClient,
    clock: Arc<AtomicI64>,
    creds: Arc<FakeCredentialStore>,
}

fn spawn_node(dir: &Path, name: &str, start_ms: i64) -> TestNode {
    static SOCK_SEQ: AtomicU64 = AtomicU64::new(1);
    let node_dir = dir.join(name);
    std::fs::create_dir_all(&node_dir).unwrap();
    let store = SqliteStore::open_at(&node_dir.join("store.json")).unwrap();
    let creds = Arc::new(FakeCredentialStore::new());
    let clock = Arc::new(AtomicI64::new(start_ms));
    let c = Arc::clone(&clock);
    let svc = Arc::new(
        crate::interface::EntryService::new_with_credentials_and_clock(
            store,
            creds.clone(),
            Arc::new(move || c.load(Ordering::Relaxed)),
        )
        .unwrap(),
    );
    let sock = node_dir.join(format!(
        "s-{}-{}.sock",
        std::process::id(),
        SOCK_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    crate::socket::serve_at(Arc::clone(&svc), sock.clone()).unwrap();
    let client = SocketClient::new(sock);
    TestNode {
        _svc: svc,
        client,
        clock,
        creds,
    }
}

fn sync_now(node: &TestNode, at_ms: i64) -> timetrack_proto::SyncNowView {
    node.clock.store(at_ms, Ordering::Relaxed);
    node.client
        .call(Request::SyncNow)
        .unwrap()
        .sync_now()
        .unwrap()
}

fn entry_desc(node: &TestNode, id: &str) -> Option<String> {
    node.client
        .call(Request::Snapshot)
        .unwrap()
        .snapshot()
        .unwrap()
        .entries
        .into_iter()
        .find(|e| e.id == id)
        .map(|e| e.description)
}

#[test]
fn two_socket_services_converge_against_synthetic_future_envelope() {
    let dir = temp_root("two-node-skew");
    let sync_dir = dir.join("shared");
    let a = spawn_node(&dir, "node-a", NOW);
    let b = spawn_node(&dir, "node-b", NOW + 1_000);

    let proj_id = a
        .client
        .call(Request::Snapshot)
        .unwrap()
        .snapshot()
        .unwrap()
        .projects[0]
        .id
        .clone();
    let e1 = a
        .client
        .call(Request::Add {
            project_id: proj_id.clone(),
            description: "present-day design".into(),
            started_at: NOW - 120_000,
            ended_at: NOW - 60_000,
        })
        .unwrap()
        .entry()
        .unwrap();
    let e2 = a
        .client
        .call(Request::Add {
            project_id: proj_id.clone(),
            description: "keep me alive".into(),
            started_at: NOW - 90_000,
            ended_at: NOW - 30_000,
        })
        .unwrap()
        .entry()
        .unwrap();

    let en_a = a
        .client
        .call(Request::SyncEnable {
            folder: sync_dir.to_string_lossy().into_owned(),
            pairing_code: None,
        })
        .unwrap()
        .sync_enable()
        .unwrap();
    b.client
        .call(Request::SyncEnable {
            folder: sync_dir.to_string_lossy().into_owned(),
            pairing_code: en_a.pairing_code.clone(),
        })
        .unwrap()
        .sync_enable()
        .unwrap();

    // Synthetic third peer (separate file so it never collides with A or B's publisher).
    let synth_dev = "deadbeefdeadbeefdeadbeefdeadbeef";
    let key = load_sync_key(&*a.creds).unwrap().unwrap();
    let local_skew_rows = SyncRows {
        projects: vec![ProjectRow {
            project: Project {
                id: proj_id.clone(),
                name: "General".into(),
                colour: None,
                archived: false,
            },
            created_at: NOW - 120_000,
            updated_at: NOW,
            device_id: a
                .client
                .call(Request::SyncStatus)
                .unwrap()
                .sync_status()
                .unwrap()
                .device_id,
        }],
        entries: vec![
            entry_row(
                &e1.id,
                "synthetic far-future overwrite",
                NOW + 365 * DAY_MS,
                synth_dev,
            ),
            entry_row(
                "77777777-7777-4777-8777-777777777777",
                "brand-new from +1h skewed peer",
                NOW + 3_600_000,
                synth_dev,
            ),
        ],
        ..Default::default()
    };
    let mut synth_env = envelope_from(synth_dev, NOW + 5_000, &local_skew_rows);
    for e in &mut synth_env.entries {
        e.project_id = proj_id.clone();
    }
    synth_env.tombstones.push(SyncedTombstone {
        id: e2.id.clone(),
        kind: "entry".into(),
        deleted_at: NOW + 365 * DAY_MS,
        device_id: synth_dev.into(),
    });
    publish_envelope(&sync_dir, &synth_env, &key).unwrap();

    let now_a = NOW + 60_000;
    let r1_a = sync_now(&a, now_a);
    assert!(
        r1_a.warnings
            .iter()
            .any(|w| w.contains(short(&e1.id)) && w.contains(short(synth_dev)))
    );
    let r1_b = sync_now(&b, now_a + 1_000);
    assert!(r1_b.warnings.iter().any(|w| w.contains(short(&e1.id))));

    let new_id = "77777777-7777-4777-8777-777777777777";
    for node in [&a, &b] {
        assert_eq!(
            entry_desc(node, &e1.id).as_deref(),
            Some("present-day design"),
            "future edit must not clobber local edit"
        );
        assert_eq!(
            entry_desc(node, &e2.id).as_deref(),
            Some("keep me alive"),
            "far-future tombstone must not wipe live entry"
        );
        assert_eq!(
            entry_desc(node, new_id).as_deref(),
            Some("brand-new from +1h skewed peer"),
            "brand-new all-skewed record syncs"
        );
        let st = node
            .client
            .call(Request::SyncStatus)
            .unwrap()
            .sync_status()
            .unwrap();
        assert!(
            st.merged_through >= NOW + 5_000,
            "watermark advanced: {}",
            st.merged_through
        );
        assert!(
            st.peers
                .iter()
                .any(|p| p.device_id == synth_dev && !p.quarantined)
        );
        assert!(
            st.last_error
                .as_deref()
                .is_some_and(|e| e.contains(short(synth_dev)))
        );
    }

    // Second convergence round between A and B's own files (E_new now in both local stores).
    let r2_a = sync_now(&a, now_a + 10_000);
    let r2_b = sync_now(&b, now_a + 20_000);
    assert_eq!(
        entry_desc(&a, new_id).as_deref(),
        Some("brand-new from +1h skewed peer")
    );
    assert_eq!(
        entry_desc(&b, new_id).as_deref(),
        Some("brand-new from +1h skewed peer")
    );
    assert_eq!(
        r2_b.status.unresolved_conflicts,
        r1_b.status.unresolved_conflicts
    );
    assert_eq!(
        r2_a.status.unresolved_conflicts,
        r1_a.status.unresolved_conflicts
    );

    // Subsequent real-time local edit on A wins immediately on A and on B (lock-in broken).
    sync_now(&a, now_a + 60_000);
    a.client
        .call(Request::SetText {
            id: e1.id.clone(),
            description: "real-time follow-up".into(),
        })
        .unwrap()
        .entry()
        .unwrap();
    sync_now(&a, now_a + 61_000);
    sync_now(&b, now_a + 62_000);
    assert_eq!(
        entry_desc(&a, &e1.id).as_deref(),
        Some("real-time follow-up")
    );
    assert_eq!(
        entry_desc(&b, &e1.id).as_deref(),
        Some("real-time follow-up")
    );

    // Conflict restore end-to-end on B: restoring skewed loser re-stamps present time and wins next merges.
    let conflicts_b = b
        .client
        .call(Request::SyncConflicts {
            include_restored: false,
        })
        .unwrap()
        .sync_conflicts()
        .unwrap();
    let target = conflicts_b
        .iter()
        .find(|c| c.loser_device_id == synth_dev && c.record_id == e1.id)
        .expect("skewed loser journaled on B");
    let prefix: String = target.id.chars().take(8).collect();
    let restored_now = now_a + 120_000;
    b.clock.store(restored_now, Ordering::Relaxed);
    b.client
        .call(Request::SyncRestoreConflict { id: prefix })
        .unwrap()
        .unit()
        .unwrap();
    assert_eq!(
        entry_desc(&b, &e1.id).as_deref(),
        Some("synthetic far-future overwrite")
    );
    sync_now(&b, restored_now + 1_000);
    sync_now(&a, restored_now + 2_000);
    assert_eq!(
        entry_desc(&b, &e1.id).as_deref(),
        Some("synthetic far-future overwrite")
    );
    assert_eq!(
        entry_desc(&a, &e1.id).as_deref(),
        Some("synthetic far-future overwrite")
    );

    // Restored conflict does not reappear as unresolved on further ticks with skewed peer still present.
    let after_restore_b = b
        .client
        .call(Request::SyncConflicts {
            include_restored: false,
        })
        .unwrap()
        .sync_conflicts()
        .unwrap();
    assert!(!after_restore_b.iter().any(|c| c.id == target.id));
    sync_now(&b, restored_now + 61_000);
    let after_restore_b2 = b
        .client
        .call(Request::SyncConflicts {
            include_restored: false,
        })
        .unwrap()
        .sync_conflicts()
        .unwrap();
    assert_eq!(after_restore_b.len(), after_restore_b2.len());

    let _ = std::fs::remove_dir_all(&dir);
}
