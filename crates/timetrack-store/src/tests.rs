/* store/tests.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

use super::*;
use crate::schema::{SCHEMA_V1, SCHEMA_V2, SCHEMA_V4, SCHEMA_V5, SCHEMA_V7, migrate_with};
use rusqlite::{Connection, params};
use timetrack_core::{
    Entry, EntrySource, ExternalItem, ExternalKind, Journal, JsonStore, Project, STORE_VERSION,
    Store,
};

fn dir(name: &str) -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "timetrack-store-test-{}-{seq}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn sample() -> Store {
    Store {
        version: STORE_VERSION,
        projects: vec![
            Project {
                id: "p1".into(),
                name: "Work".into(),
                colour: Some(0x2ea043),
                archived: false,
            },
            Project {
                id: "p2".into(),
                name: "Home".into(),
                colour: None,
                archived: true,
            },
        ],
        entries: vec![
            Entry {
                id: "e1".into(),
                project_id: "p1".into(),
                description: "review".into(),
                started_at: 1_000,
                ended_at: 61_000,
                source: EntrySource::Manual,
                note: Some("n".into()),
            },
            Entry {
                id: "e2".into(),
                project_id: "p2".into(),
                description: String::new(),
                started_at: 120_000,
                ended_at: 150_000,
                source: EntrySource::QuickAdd,
                note: None,
            },
        ],
    }
}

#[test]
fn save_all_then_load_round_trips_in_order() {
    let path = dir("rt").join("store.db");
    let db = SqliteStore::open_file(&path).unwrap();
    db.save_all(&sample(), 999).unwrap();
    assert_eq!(db.load().unwrap(), sample());
    // A reopened database reads the same store and the same device.
    let again = SqliteStore::open_file(&path).unwrap();
    assert_eq!(again.load().unwrap(), sample());
    assert_eq!(again.device_id(), db.device_id());
    assert_eq!(db.device_id().len(), 32);
}

#[test]
fn apply_upserts_and_tombstones_removals() {
    let db = SqliteStore::open_file(&dir("apply").join("store.db")).unwrap();
    let before = sample();
    db.save_all(&before, 1_000).unwrap();
    let mut after = before.clone();
    after.entries[0].description = "edited".into();
    after.entries.remove(1);
    let diff = Journal::between(&before, &after);
    let rev = db.apply(&diff, 2_000).unwrap();
    assert_eq!(rev, 3);
    assert_eq!(db.load().unwrap(), after);
    let stones = db.tombstones().unwrap();
    assert_eq!(stones.len(), 1);
    assert_eq!(stones[0].id, "e2");
    assert_eq!(stones[0].kind, "entry");
    assert_eq!(stones[0].deleted_at, 2_000);
    assert_eq!(stones[0].device_id, db.device_id());
    // An empty diff is a no-op, like the journal's was.
    let noop_rev = db.apply(&Journal::default(), 3_000).unwrap();
    assert_eq!(noop_rev, 3);
    assert_eq!(db.load().unwrap(), after);
}

#[test]
fn open_at_imports_json_once_and_leaves_it_untouched() {
    let d = dir("import");
    let json_path = d.join("store.json");
    let json = JsonStore::new(json_path.clone());
    json.save(&sample()).unwrap();
    // A journal-only change on top of the checkpoint, as a live v1
    // store would hold: the importer must replay it.
    let mut after = sample();
    after.entries[0].description = "journaled".into();
    json.append(&Journal::between(&sample(), &after)).unwrap();
    let checkpoint = std::fs::read(&json_path).unwrap();
    let journal = std::fs::read(json.journal_path()).unwrap();

    let db = SqliteStore::open_at(&json_path).unwrap();
    // ADR 0018: the import remints sequential ids, so compare by
    // content rather than by id — same projects, same entries on the
    // same projects, journal replayed.
    let imported = db.load().unwrap();
    assert_eq!(imported.projects.len(), after.projects.len());
    assert_eq!(imported.entries.len(), after.entries.len());
    assert_eq!(
        imported.entries[0].description, "journaled",
        "checkpoint + journal imported"
    );
    for p in &imported.projects {
        assert!(is_uuid(&p.id), "project id reminted: {}", p.id);
    }
    for e in &imported.entries {
        assert!(is_uuid(&e.id), "entry id reminted: {}", e.id);
        assert!(
            is_uuid(&e.project_id),
            "entry link reminted: {}",
            e.project_id
        );
    }
    let work = imported.projects.iter().find(|p| p.name == "Work").unwrap();
    assert_eq!(imported.entries[0].project_id, work.id);
    assert_eq!(
        std::fs::read(&json_path).unwrap(),
        checkpoint,
        "checkpoint untouched"
    );
    assert_eq!(
        std::fs::read(json.journal_path()).unwrap(),
        journal,
        "journal untouched"
    );
    // A second open does not re-import over newer database contents.
    let mut newer = imported.clone();
    newer.entries[0].description = "in db".into();
    db.apply(&Journal::between(&imported, &newer), 6_000)
        .unwrap();
    let reopened = SqliteStore::open_at(&json_path).unwrap();
    assert_eq!(reopened.load().unwrap(), newer);
}

#[test]
fn open_at_without_json_starts_empty_and_corrupt_json_refuses() {
    let d = dir("fresh");
    let db = SqliteStore::open_at(&d.join("store.json")).unwrap();
    assert_eq!(db.load().unwrap().entries.len(), 0);

    let d = dir("corrupt");
    let json_path = d.join("store.json");
    std::fs::write(&json_path, "{ not json").unwrap();
    let err = SqliteStore::open_at(&json_path).unwrap_err();
    assert!(
        err.to_string().contains("could not be read"),
        "corrupt legacy store keeps its refusal: {err}"
    );
}

#[test]
fn sources_and_suggestions_dedupe_and_decide_once() {
    let db = SqliteStore::open_file(&dir("sugg").join("store.db")).unwrap();
    let src = db
        .add_source("ics_file", "/tmp/cal.ics", Some("p1"), "Cal", 100)
        .unwrap();
    let again = db
        .add_source("ics_file", "/tmp/cal.ics", None, "", 200)
        .unwrap();
    assert_eq!(src.id, again.id, "same kind+locator is one source");
    let item = timetrack_core::ExternalItem {
        uid: "ev1".into(),
        kind: timetrack_core::ExternalKind::Event,
        title: "Review".into(),
        started_at: 1_000,
        ended_at: 61_000,
        recurring: false,
    };
    assert_eq!(
        db.upsert_suggestions(&src.id, std::slice::from_ref(&item), 1_000)
            .unwrap(),
        1
    );
    assert_eq!(
        db.upsert_suggestions(&src.id, &[item], 2_000).unwrap(),
        0,
        "a refetch inserts nothing twice"
    );
    let pending = db.suggestions(true).unwrap();
    assert_eq!(pending.len(), 1);
    assert!(
        db.decide_suggestion(&pending[0].id, "dismissed", None, 3_000)
            .unwrap()
    );
    assert!(
        !db.decide_suggestion(&pending[0].id, "confirmed", Some("e9"), 4_000)
            .unwrap(),
        "deciding twice is a no-op"
    );
    assert_eq!(db.suggestions(true).unwrap().len(), 0);
    assert_eq!(db.suggestions(false).unwrap()[0].status, "dismissed");
    let v: i64 = db
        .lock()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, SCHEMA_VERSION);
}

#[test]
fn a_newer_schema_is_refused_not_reset() {
    let d = dir("newer");
    let path = d.join("store.db");
    {
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
    }
    let err = SqliteStore::open_file(&path).unwrap_err();
    assert!(
        err.to_string().contains("newer TimeTrack"),
        "too-new database is named: {err}"
    );
}

#[test]
fn is_uuid_accepts_only_hyphenated_hex() {
    assert!(is_uuid("aaaaaaaa-0000-4000-8000-000000000001"));
    assert!(is_uuid("AAAAAAAA-0000-4000-8000-000000000001"));
    for bad in [
        "",
        "e1",
        "p1",
        "aaaaaaaa-0000-4000-8000-00000000001",
        "aaaaaaaa-0000-4000-8000-0000000000012",
        "aaaaaaa-0000-4000-8000-000000000001",
        "aaaaaaaa_0000-4000-8000-000000000001",
        "gggggggg-0000-4000-8000-000000000001",
        "aaaaaaaa-0000-4000-8000-00000000000g",
    ] {
        assert!(!is_uuid(bad), "{bad:?} is not a UUID");
    }
}

/// A v2 database holding sequential ids everywhere they can hide:
/// projects, entries, a source mapping, a confirmed suggestion's
/// entry link, and tombstones for already-deleted records. Built
/// from the real historical schema statements, never a copy.
fn v2_database(path: &Path) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(SCHEMA_V1).unwrap();
    conn.execute_batch(SCHEMA_V2).unwrap();
    conn.execute(
        "INSERT INTO projects(id, name, colour, archived, created_at, updated_at, device_id)
         VALUES ('p1', 'Work', 255, 0, 1, 2, 'dev'),
                ('p2', 'Home', NULL, 1, 1, 2, 'dev')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO entries(id, project_id, description, started_at, ended_at, source, note,
             created_at, updated_at, device_id)
         VALUES ('e1', 'p1', 'review', 1000, 61000, 0, 'n', 1, 2, 'dev'),
                ('e2', 'p2', '', 120000, 150000, 1, NULL, 1, 2, 'dev')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO tombstones(id, kind, deleted_at, device_id)
         VALUES ('e9', 'entry', 3000, 'dev'), ('p9', 'project', 3000, 'dev')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO external_sources(id, kind, locator, project_id, label,
             created_at, updated_at, device_id)
         VALUES ('src-1', 'ics_file', '/tmp/cal.ics', 'p1', 'Cal', 1, 2, 'dev')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO suggestions(id, source_id, external_uid, kind, title, started_at,
             ended_at, status, entry_id, fetched_at, decided_at)
         VALUES ('sg-1', 'src-1', 'ev1', 'event', 'Review', 1000, 61000,
             'confirmed', 'e1', 1000, 2000),
                ('sg-2', 'src-1', 'ev2', 'task', 'Pending', 2000, 26000,
             'pending', NULL, 1000, NULL)",
        [],
    )
    .unwrap();
}

/// Every row of a database, so the rollback test can prove a failed
/// migration touched nothing.
fn dump_all(path: &Path) -> Vec<String> {
    let conn = Connection::open(path).unwrap();
    let mut out = Vec::new();
    for table in [
        "meta",
        "projects",
        "entries",
        "tombstones",
        "external_sources",
        "suggestions",
    ] {
        let mut stmt = conn
            .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
            .unwrap();
        let cols = stmt.column_count();
        let rows = stmt
            .query_map([], |row| {
                (0..cols)
                    .map(|i| row.get::<_, rusqlite::types::Value>(i))
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap();
        for row in rows {
            out.push(format!("{table}: {:?}", row.unwrap()));
        }
    }
    out
}

#[test]
fn migration_v2_to_v3_remints_ids_and_keeps_everything_else() {
    let path = dir("remint").join("store.db");
    v2_database(&path);
    let db = SqliteStore::open_file(&path).unwrap();
    let store = db.load().unwrap();
    assert_eq!(store.projects.len(), 2);
    assert_eq!(store.entries.len(), 2);
    for p in &store.projects {
        assert!(is_uuid(&p.id), "project reminted: {}", p.id);
    }
    for e in &store.entries {
        assert!(is_uuid(&e.id), "entry reminted: {}", e.id);
        assert!(is_uuid(&e.project_id), "link reminted: {}", e.project_id);
    }
    let work = store.projects.iter().find(|p| p.name == "Work").unwrap();
    let home = store.projects.iter().find(|p| p.name == "Home").unwrap();
    assert_eq!(work.colour, Some(255));
    assert!(!work.archived);
    assert!(home.archived);
    let review = store
        .entries
        .iter()
        .find(|e| e.description == "review")
        .unwrap();
    assert_eq!(review.project_id, work.id);
    assert_eq!((review.started_at, review.ended_at), (1_000, 61_000));
    assert_eq!(review.source, EntrySource::Manual);
    assert_eq!(review.note.as_deref(), Some("n"));
    let quick = store
        .entries
        .iter()
        .find(|e| e.description.is_empty())
        .unwrap();
    assert_eq!(quick.project_id, home.id);
    assert_eq!(quick.source, EntrySource::QuickAdd);
    assert_eq!(store.total_ms(), 60_000 + 30_000);
    // The source mapping and the confirmed suggestion's link followed;
    // source ids reminted to UUIDs by v5→v6 (#172).
    let sources = db.sources().unwrap();
    assert_eq!(sources.len(), 1);
    assert!(
        is_uuid(&sources[0].id),
        "source id reminted: {}",
        sources[0].id
    );
    assert_eq!(sources[0].project_id.as_deref(), Some(work.id.as_str()));
    let suggestions = db.suggestions(false).unwrap();
    assert_eq!(suggestions.len(), 2);
    let confirmed = suggestions.iter().find(|s| s.id == "sg-1").unwrap();
    assert_eq!(confirmed.source_id, sources[0].id);
    assert_eq!(confirmed.entry_id.as_deref(), Some(review.id.as_str()));
    let pending = suggestions.iter().find(|s| s.id == "sg-2").unwrap();
    assert_eq!(pending.source_id, sources[0].id);
    assert_eq!(pending.entry_id, None);
    // Tombstones for deleted records gained fresh ids; kinds and
    // timestamps preserved.
    let stones = db.tombstones().unwrap();
    assert_eq!(stones.len(), 2);
    for stone in &stones {
        assert!(is_uuid(&stone.id), "tombstone reminted: {}", stone.id);
        assert_eq!(stone.deleted_at, 3_000);
        assert_eq!(stone.device_id, "dev");
    }
    assert!(stones.iter().any(|s| s.kind == "entry"));
    assert!(stones.iter().any(|s| s.kind == "project"));
    // Schema bumped, record order preserved.
    let v: i64 = db
        .lock()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, SCHEMA_VERSION);
    assert_eq!(store.projects[0].name, "Work");
    assert_eq!(store.projects[1].name, "Home");
}

#[test]
fn a_failed_remint_rolls_back_to_an_untouched_v2() {
    let path = dir("remint-rollback").join("store.db");
    v2_database(&path);
    let before = dump_all(&path);
    // Fail while minting tombstone ids: the project and entry
    // UPDATEs already ran inside the migration transaction, so only
    // a real rollback leaves the rows byte-identical.
    let mut calls = 0;
    let mut failing = || -> StoreResult<String> {
        calls += 1;
        if calls > 4 {
            return Err(StoreError::Invalid {
                path: "test".into(),
                reason: "boom".into(),
            });
        }
        Ok(format!("00000000-0000-4000-8000-{calls:012}"))
    };
    let mut conn = Connection::open(&path).unwrap();
    let err = migrate_with(&mut conn, &path, &mut failing).unwrap_err();
    assert!(
        err.to_string().contains("boom"),
        "the generator failure surfaces: {err}"
    );
    drop(conn);
    let v: i64 = Connection::open(&path)
        .unwrap()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, 2, "a failed migration keeps the old version");
    assert_eq!(dump_all(&path), before, "a failed migration touches no row");
    // And the database is not wedged: the next open migrates cleanly.
    let db = SqliteStore::open_file(&path).unwrap();
    assert!(
        db.load().unwrap().projects.iter().all(|p| is_uuid(&p.id)),
        "a later open still remints"
    );
}

#[test]
fn remint_store_ids_leaves_uuids_alone() {
    let keep = "aaaaaaaa-0000-4000-8000-000000000001".to_string();
    let mut store = Store {
        version: STORE_VERSION,
        projects: vec![
            Project {
                id: keep.clone(),
                name: "Kept".into(),
                colour: None,
                archived: false,
            },
            Project {
                id: "p2".into(),
                name: "Reminted".into(),
                colour: None,
                archived: false,
            },
        ],
        entries: vec![Entry {
            id: "e1".into(),
            project_id: "p2".into(),
            description: "x".into(),
            started_at: 0,
            ended_at: 1,
            source: EntrySource::Manual,
            note: None,
        }],
    };
    let mut n = 0;
    remint_store_ids(&mut store, &mut || {
        n += 1;
        Ok(format!("00000000-0000-4000-8000-{n:012}"))
    })
    .unwrap();
    assert_eq!(store.projects[0].id, keep, "a UUID id is never rewritten");
    assert!(is_uuid(&store.projects[1].id));
    assert!(is_uuid(&store.entries[0].id));
    assert_eq!(store.entries[0].project_id, store.projects[1].id);
    assert_eq!(n, 2, "only the two sequential ids mint");
}

#[test]
fn migration_v3_to_v4_adds_credential_columns_and_keeps_rows() {
    // A v3 database: the v2 schema statements plus the version bump
    // (the v2→v3 remint changes ids, not the schema, so a bumped v2
    // shape is schema-v3 for this migration's purposes).
    let path = dir("cred-migrate").join("store.db");
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(SCHEMA_V1).unwrap();
        conn.execute_batch(SCHEMA_V2).unwrap();
        conn.execute(
            "INSERT INTO external_sources(id, kind, locator, project_id, label,
                 created_at, updated_at, device_id)
             VALUES ('src-1', 'caldav', 'https://cal.test/u/', NULL, 'Cal', 1, 2, 'dev')",
            [],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 3).unwrap();
    }
    let db = SqliteStore::open_file(&path).unwrap();
    let v: i64 = db
        .lock()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, SCHEMA_VERSION);
    let sources = db.sources().unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].locator, "https://cal.test/u/");
    assert_eq!(sources[0].cred_ref, None, "old rows gain no credential");
    assert_eq!(sources[0].cred_username, None);
}

#[test]
fn credential_refs_round_trip_and_remove_source_clears_pending_only() {
    let db = SqliteStore::open_file(&dir("cred-refs").join("store.db")).unwrap();
    let src = db
        .add_source("caldav", "https://cal.test/u/", None, "Cal", 100)
        .unwrap();
    assert_eq!(src.cred_ref, None);
    assert!(
        db.set_source_credential_ref(&src.id, "caldav/abc", "alice")
            .unwrap(),
        "setting on a known source"
    );
    assert!(
        !db.set_source_credential_ref("src-nope", "r", "u").unwrap(),
        "setting on an unknown source refuses"
    );
    let got = db.source(&src.id).unwrap().unwrap();
    assert_eq!(got.cred_ref.as_deref(), Some("caldav/abc"));
    assert_eq!(got.cred_username.as_deref(), Some("alice"));
    assert!(db.clear_source_credential_ref(&src.id).unwrap());
    assert!(
        !db.clear_source_credential_ref("src-nope").unwrap(),
        "clearing an unknown source refuses"
    );
    let cleared = db.source(&src.id).unwrap().unwrap();
    assert_eq!(cleared.cred_ref, None);
    assert_eq!(cleared.cred_username, None);

    // Removing the source takes its still-pending suggestions
    // with it (#153) — but decided rows stay as history.
    let item = |uid: &str| timetrack_core::ExternalItem {
        uid: uid.into(),
        kind: timetrack_core::ExternalKind::Event,
        title: format!("Event {uid}"),
        started_at: 1_000,
        ended_at: 61_000,
        recurring: false,
    };
    db.upsert_suggestions(&src.id, &[item("ev1"), item("ev2")], 1_000)
        .unwrap();
    let pending = db.suggestions(true).unwrap();
    assert_eq!(pending.len(), 2);
    db.decide_suggestion(&pending[0].id, "dismissed", None, 2_000)
        .unwrap();
    assert!(db.remove_source(&src.id, 3_000).unwrap());
    assert!(
        !db.remove_source(&src.id, 4_000).unwrap(),
        "twice is a no-op"
    );
    assert!(db.source(&src.id).unwrap().is_none());
    assert!(db.suggestions(true).unwrap().is_empty());
    let decided = db.suggestions(false).unwrap();
    assert_eq!(decided.len(), 1, "the decided row survives the removal");
    assert_eq!(decided[0].status, "dismissed");
}

#[test]
fn update_source_rewrites_fields_and_leaves_suggestions_alone() {
    let db = SqliteStore::open_file(&dir("src-update").join("store.db")).unwrap();
    let src = db
        .add_source("ics_file", "/tmp/cal.ics", Some("p1"), "Cal", 100)
        .unwrap();
    let item = timetrack_core::ExternalItem {
        uid: "ev1".into(),
        kind: timetrack_core::ExternalKind::Event,
        title: "Review".into(),
        started_at: 1_000,
        ended_at: 61_000,
        recurring: false,
    };
    db.upsert_suggestions(&src.id, std::slice::from_ref(&item), 1_000)
        .unwrap();
    let pending = db.suggestions(true).unwrap();
    db.decide_suggestion(&pending[0].id, "dismissed", None, 2_000)
        .unwrap();
    db.upsert_suggestions(
        &src.id,
        &[timetrack_core::ExternalItem {
            uid: "ev2".into(),
            ..item.clone()
        }],
        3_000,
    )
    .unwrap();

    let updated = db
        .update_source(
            &src.id,
            "ics_url",
            "https://cal.test/cal.ics",
            None,
            "Remote",
            4_000,
        )
        .unwrap()
        .expect("a known source updates");
    assert_eq!(updated.id, src.id, "the identity never moves");
    assert_eq!(updated.kind, "ics_url");
    assert_eq!(updated.locator, "https://cal.test/cal.ics");
    assert_eq!(updated.project_id, None, "the mapping clears");
    assert_eq!(updated.label, "Remote");
    assert_eq!(
        db.source(&src.id).unwrap().unwrap(),
        updated,
        "the row reads back as written"
    );
    // Pending and decided suggestions alike survive the edit.
    assert_eq!(db.suggestions(true).unwrap().len(), 1);
    assert_eq!(db.suggestions(false).unwrap().len(), 2);
    assert!(
        db.update_source("src-nope", "ics_file", "/x", None, "X", 5_000)
            .unwrap()
            .is_none(),
        "an unknown source updates to nothing"
    );
}

#[test]
fn update_source_purges_sync_state_only_when_identity_moves() {
    let db = SqliteStore::open_file(&dir("src-update-sync").join("store.db")).unwrap();
    let src = db
        .add_source("caldav", "https://cal.test/u/", None, "Cal", 100)
        .unwrap();
    db.set_caldav_sync_state(&src.id, Some("tok-1"), Some("ctag-1"), 200)
        .unwrap();
    db.upsert_caldav_resource(&src.id, "/cal/a.ics", Some("\"v1\""), Some("hash-1"), 200)
        .unwrap();

    // A label-only edit keeps the sync state: the collection did
    // not move, so the token still describes it.
    db.update_source(
        &src.id,
        "caldav",
        "https://cal.test/u/",
        None,
        "Renamed",
        300,
    )
    .unwrap()
    .unwrap();
    let state = db.caldav_sync_state(&src.id).unwrap().unwrap();
    assert_eq!(state.sync_token.as_deref(), Some("tok-1"));
    assert_eq!(db.caldav_resources(&src.id).unwrap().len(), 1);

    // A moved locator invalidates both; the next refresh starts whole.
    db.update_source(
        &src.id,
        "caldav",
        "https://cal.test/v/",
        None,
        "Renamed",
        400,
    )
    .unwrap()
    .unwrap();
    assert_eq!(db.caldav_sync_state(&src.id).unwrap(), None);
    assert!(db.caldav_resources(&src.id).unwrap().is_empty());
}

#[test]
fn migration_v4_to_v5_adds_sync_tables_and_keeps_rows() {
    // A v4 database: the historical statements plus the bump, with
    // a source and a suggestion already in it.
    let path = dir("sync-migrate").join("store.db");
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(SCHEMA_V1).unwrap();
        conn.execute_batch(SCHEMA_V2).unwrap();
        conn.execute_batch(SCHEMA_V4).unwrap();
        conn.execute(
            "INSERT INTO external_sources(id, kind, locator, project_id, label,
                 created_at, updated_at, device_id)
             VALUES ('src-1', 'caldav', 'https://cal.test/u/', NULL, 'Cal', 1, 2, 'dev')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO suggestions(id, source_id, external_uid, kind, title,
                 started_at, ended_at, fetched_at)
             VALUES ('sg-1', 'src-1', 'ev1', 'event', 'Review', 1000, 61000, 3)",
            [],
        )
        .unwrap();
        let v: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, 4);
    }
    let db = SqliteStore::open_file(&path).unwrap();
    let v: i64 = db
        .lock()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, SCHEMA_VERSION);
    // Old rows survive, with no attribution — the state reconcile
    // treats as "cannot attribute, never withdraw".
    let sources = db.sources().unwrap();
    assert_eq!(sources.len(), 1);
    assert!(is_uuid(&sources[0].id));
    let pending = db.suggestions(true).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].source_id, sources[0].id);
    assert_eq!(pending[0].title, "Review");
    let href: Option<String> = db
        .lock()
        .query_row(
            "SELECT resource_href FROM suggestions WHERE id = 'sg-1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(href, None);
    // And the new tables answer under the reminted source UUID.
    assert_eq!(db.caldav_sync_state(&sources[0].id).unwrap(), None);
    assert!(db.caldav_resources(&sources[0].id).unwrap().is_empty());
}

#[test]
fn caldav_sync_state_and_resources_round_trip() {
    let db = SqliteStore::open_file(&dir("sync-rt").join("store.db")).unwrap();
    let src = db
        .add_source("caldav", "https://cal.test/u/", None, "Cal", 100)
        .unwrap();
    assert_eq!(db.caldav_sync_state(&src.id).unwrap(), None);
    db.set_caldav_sync_state(&src.id, Some("tok-1"), Some("ctag-1"), 200)
        .unwrap();
    assert_eq!(
        db.caldav_sync_state(&src.id).unwrap(),
        Some(CaldavSyncState {
            sync_token: Some("tok-1".into()),
            ctag: Some("ctag-1".into()),
        })
    );
    // Re-recording replaces both halves, and clears what is gone
    // (a PROPFIND resync after a dead token keeps no token).
    db.set_caldav_sync_state(&src.id, None, Some("ctag-2"), 300)
        .unwrap();
    assert_eq!(
        db.caldav_sync_state(&src.id).unwrap(),
        Some(CaldavSyncState {
            sync_token: None,
            ctag: Some("ctag-2".into()),
        })
    );
    db.upsert_caldav_resource(
        &src.id,
        "https://cal.test/u/a.ics",
        Some("\"1\""),
        Some("h1"),
        200,
    )
    .unwrap();
    db.upsert_caldav_resource(&src.id, "https://cal.test/u/b.ics", None, Some("h2"), 200)
        .unwrap();
    assert_eq!(
        db.caldav_resources(&src.id).unwrap(),
        [
            CaldavResource {
                href: "https://cal.test/u/a.ics".into(),
                etag: Some("\"1\"".into()),
                content_hash: Some("h1".into()),
            },
            CaldavResource {
                href: "https://cal.test/u/b.ics".into(),
                etag: None,
                content_hash: Some("h2".into()),
            },
        ]
    );
    // Removing the source takes the sync state with it.
    assert!(db.remove_source(&src.id, 400).unwrap());
    assert_eq!(db.caldav_sync_state(&src.id).unwrap(), None);
    assert!(db.caldav_resources(&src.id).unwrap().is_empty());
}

#[test]
fn reconcile_inserts_updates_and_withdraws_only_its_own() {
    use timetrack_core::{ExternalItem, ExternalKind};
    let db = SqliteStore::open_file(&dir("reconcile").join("store.db")).unwrap();
    let src = db
        .add_source("caldav", "https://cal.test/u/", None, "Cal", 100)
        .unwrap();
    let item = |uid: &str, title: &str, start: i64| ExternalItem {
        uid: uid.into(),
        kind: ExternalKind::Event,
        title: title.into(),
        started_at: start,
        ended_at: start + 3_600_000,
        recurring: false,
    };
    // A first fetch attributes two occurrences to the resource.
    let counts = db
        .reconcile_caldav_resource(
            &src.id,
            "https://cal.test/u/a.ics",
            &[item("ev1", "Standup", 1_000), item("ev2", "Review", 2_000)],
            100,
        )
        .unwrap();
    assert_eq!(
        counts,
        ReconcileCounts {
            inserted: 2,
            updated: 0,
            withdrawn: 0,
        }
    );
    // A second resource's occurrence, plus an unattributed legacy
    // row (a `.ics` upsert, which sets no resource).
    db.reconcile_caldav_resource(
        &src.id,
        "https://cal.test/u/b.ics",
        &[item("ev3", "Other", 3_000)],
        100,
    )
    .unwrap();
    db.upsert_suggestions(&src.id, &[item("ev9", "Legacy", 9_000)], 100)
        .unwrap();
    // The resource changes: ev1 retitled, ev2 gone, ev4 new.
    let counts = db
        .reconcile_caldav_resource(
            &src.id,
            "https://cal.test/u/a.ics",
            &[
                item("ev1", "Standup moved", 1_000),
                item("ev4", "New", 4_000),
            ],
            200,
        )
        .unwrap();
    assert_eq!(
        counts,
        ReconcileCounts {
            inserted: 1,
            updated: 1,
            withdrawn: 1,
        }
    );
    let titles: Vec<(String, String)> = db
        .suggestions(true)
        .unwrap()
        .into_iter()
        .map(|s| (s.external_uid, s.title))
        .collect();
    assert!(titles.contains(&("ev1".into(), "Standup moved".into())));
    assert!(titles.contains(&("ev4".into(), "New".into())));
    assert!(
        titles.contains(&("ev3".into(), "Other".into())),
        "another resource's pending suggestion is untouched: {titles:?}"
    );
    assert!(
        titles.contains(&("ev9".into(), "Legacy".into())),
        "an unattributed row is never withdrawn: {titles:?}"
    );
    assert!(
        !titles.iter().any(|(uid, _)| uid == "ev2"),
        "the dropped occurrence is withdrawn: {titles:?}"
    );
    // A re-fetch that matches pending rows changes nothing.
    let counts = db
        .reconcile_caldav_resource(
            &src.id,
            "https://cal.test/u/a.ics",
            &[
                item("ev1", "Standup moved", 1_000),
                item("ev4", "New", 4_000),
            ],
            300,
        )
        .unwrap();
    assert_eq!(counts, ReconcileCounts::default());
}

#[test]
fn reconcile_never_revives_a_decision() {
    use timetrack_core::{ExternalItem, ExternalKind};
    let db = SqliteStore::open_file(&dir("reconcile-decided").join("store.db")).unwrap();
    let src = db
        .add_source("caldav", "https://cal.test/u/", None, "Cal", 100)
        .unwrap();
    let item = ExternalItem {
        uid: "ev1".into(),
        kind: ExternalKind::Event,
        title: "Review".into(),
        started_at: 1_000,
        ended_at: 61_000,
        recurring: false,
    };
    db.reconcile_caldav_resource(
        &src.id,
        "https://cal.test/u/a.ics",
        std::slice::from_ref(&item),
        100,
    )
    .unwrap();
    let pending = db.suggestions(true).unwrap();
    assert_eq!(pending.len(), 1);
    db.decide_suggestion(&pending[0].id, "dismissed", None, 200)
        .unwrap();
    // The event reappears remotely (or the token died and a full
    // resync replays it): the dismissal stands, nothing new.
    let counts = db
        .reconcile_caldav_resource(
            &src.id,
            "https://cal.test/u/a.ics",
            std::slice::from_ref(&item),
            300,
        )
        .unwrap();
    assert_eq!(counts, ReconcileCounts::default());
    assert!(db.suggestions(true).unwrap().is_empty());
    assert_eq!(db.suggestions(false).unwrap().len(), 1);
    // Withdrawing the resource keeps the dismissal too.
    assert_eq!(
        db.withdraw_caldav_resource(&src.id, "https://cal.test/u/a.ics")
            .unwrap(),
        0
    );
    let all = db.suggestions(false).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].status, "dismissed");
}

#[test]
fn withdraw_keeps_confirmed_entries_and_drops_validators() {
    use timetrack_core::{ExternalItem, ExternalKind};
    let db = SqliteStore::open_file(&dir("withdraw").join("store.db")).unwrap();
    let src = db
        .add_source("caldav", "https://cal.test/u/", None, "Cal", 100)
        .unwrap();
    let item = |uid: &str| ExternalItem {
        uid: uid.into(),
        kind: ExternalKind::Event,
        title: uid.into(),
        started_at: 1_000,
        ended_at: 61_000,
        recurring: false,
    };
    db.reconcile_caldav_resource(
        &src.id,
        "https://cal.test/u/a.ics",
        &[item("ev1"), item("ev2")],
        100,
    )
    .unwrap();
    db.upsert_caldav_resource(
        &src.id,
        "https://cal.test/u/a.ics",
        Some("\"1\""),
        Some("h"),
        100,
    )
    .unwrap();
    let pending = db.suggestions(true).unwrap();
    db.decide_suggestion(&pending[0].id, "confirmed", Some("e1"), 200)
        .unwrap();
    assert_eq!(
        db.withdraw_caldav_resource(&src.id, "https://cal.test/u/a.ics")
            .unwrap(),
        1,
        "only the still-pending suggestion withdraws"
    );
    let all = db.suggestions(false).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].status, "confirmed");
    assert_eq!(all[0].entry_id.as_deref(), Some("e1"));
    assert!(
        db.caldav_resources(&src.id).unwrap().is_empty(),
        "the validator row goes with the resource"
    );
}

#[test]
fn a_failed_remint_leaves_the_imported_store_untouched() {
    let mut store = sample();
    let before = store.clone();
    let mut calls = 0;
    let err = remint_store_ids(&mut store, &mut || -> StoreResult<String> {
        calls += 1;
        if calls > 1 {
            return Err(StoreError::Invalid {
                path: "test".into(),
                reason: "boom".into(),
            });
        }
        Ok("00000000-0000-4000-8000-000000000001".into())
    })
    .unwrap_err();
    assert!(err.to_string().contains("boom"));
    assert_eq!(store, before);
}

fn v5_database(path: &Path) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(SCHEMA_V1).unwrap();
    conn.execute_batch(SCHEMA_V2).unwrap();
    conn.execute_batch(SCHEMA_V4).unwrap();
    conn.execute_batch(SCHEMA_V5).unwrap();
    let proj = "11111111-1111-4111-8111-111111111111";
    let ent = "22222222-2222-4222-8222-222222222222";
    let already_uuid_src = "33333333-3333-4333-8333-333333333333";
    conn.execute(
        "INSERT INTO projects(id, name, colour, archived, created_at, updated_at, device_id)
         VALUES (?1, 'Work', 255, 0, 1, 2, 'dev')",
        params![proj],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO entries(id, project_id, description, started_at, ended_at, source, note,
             created_at, updated_at, device_id)
         VALUES (?1, ?2, 'review', 1000, 61000, 2, NULL, 1, 2, 'dev')",
        params![ent, proj],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO external_sources(id, kind, locator, project_id, label,
             cred_ref, cred_username, created_at, updated_at, device_id)
         VALUES ('src-legacy-1', 'caldav', 'https://cal.test/1/', ?1, 'One',
             'caldav/src-legacy-1', 'alice', 1, 2, 'dev'),
                (?2, 'ics_file', '/tmp/a.ics', ?1, 'Two',
             NULL, NULL, 1, 2, 'dev')",
        params![proj, already_uuid_src],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO suggestions(id, source_id, external_uid, kind, title, started_at,
             ended_at, status, entry_id, fetched_at, decided_at, resource_href)
         VALUES ('sg-1', 'src-legacy-1', 'ev1', 'event', 'Review', 1000, 61000,
             'confirmed', ?1, 1000, 2000, '/1/a.ics'),
                ('sg-2', 'src-deleted-old', 'ev2', 'event', 'Orphan', 2000, 62000,
             'dismissed', NULL, 1000, 2000, NULL),
                ('sg-3', ?2, 'ev3', 'event', 'Kept', 3000, 63000,
             'pending', NULL, 1000, NULL, NULL)",
        params![ent, already_uuid_src],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO caldav_sync(source_id, sync_token, ctag, updated_at)
         VALUES ('src-legacy-1', 'tok-1', 'ctag-1', 10)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO caldav_resources(source_id, href, etag, content_hash, seen_at)
         VALUES ('src-legacy-1', '/1/a.ics', '\"v1\"', 'h1', 10)",
        [],
    )
    .unwrap();
}

#[test]
fn migration_v5_to_v6_remints_source_ids_and_keeps_cred_ref() {
    let path = dir("v5-v6").join("store.db");
    v5_database(&path);
    let db = SqliteStore::open_file(&path).unwrap();

    let store = db.load().unwrap();
    assert_eq!(store.entries.len(), 1);
    assert_eq!(store.total_ms(), 60_000);

    let sources = db.sources().unwrap();
    assert_eq!(sources.len(), 2);
    for s in &sources {
        assert!(is_uuid(&s.id), "source id must be UUID: {}", s.id);
        assert!(
            !s.id.starts_with("src-"),
            "no src-* id may remain: {}",
            s.id
        );
    }
    let one = sources.iter().find(|s| s.label == "One").unwrap();
    let two = sources.iter().find(|s| s.label == "Two").unwrap();
    assert_eq!(
        two.id, "33333333-3333-4333-8333-333333333333",
        "already-UUID source id is untouched"
    );
    // Per-device OS keyring pointer must stay intact across remint.
    assert_eq!(one.cred_ref.as_deref(), Some("caldav/src-legacy-1"));
    assert_eq!(one.cred_username.as_deref(), Some("alice"));

    let suggestions = db.suggestions(false).unwrap();
    for sg in &suggestions {
        assert!(
            is_uuid(&sg.source_id),
            "suggestion {} source_id must be UUID: {}",
            sg.id,
            sg.source_id
        );
        assert!(!sg.source_id.starts_with("src-"));
    }
    let sg1 = suggestions.iter().find(|s| s.id == "sg-1").unwrap();
    let sg2 = suggestions.iter().find(|s| s.id == "sg-2").unwrap();
    let sg3 = suggestions.iter().find(|s| s.id == "sg-3").unwrap();
    assert_eq!(sg1.source_id, one.id);
    assert_ne!(sg2.source_id, one.id);
    assert_eq!(sg3.source_id, two.id);

    assert_eq!(
        db.caldav_sync_state(&one.id)
            .unwrap()
            .unwrap()
            .sync_token
            .as_deref(),
        Some("tok-1")
    );
    assert_eq!(db.caldav_resources(&one.id).unwrap().len(), 1);
    assert_eq!(db.caldav_sync_state("src-legacy-1").unwrap(), None);
    assert!(db.caldav_resources("src-legacy-1").unwrap().is_empty());
}

#[test]
fn a_failed_v5_to_v6_source_remint_rolls_back_to_an_untouched_v5() {
    let path = dir("v5-v6-rollback").join("store.db");
    v5_database(&path);
    let before = dump_all(&path);

    // Fail on the 2nd mint (after the 1st source id was already mapped,
    // before/during orphan suggestion remint): transaction must roll back.
    let mut calls = 0;
    let mut failing = || -> StoreResult<String> {
        calls += 1;
        if calls > 1 {
            return Err(StoreError::Invalid {
                path: "test".into(),
                reason: "boom".into(),
            });
        }
        Ok(format!("00000000-0000-4000-8000-{calls:012}"))
    };
    let mut conn = Connection::open(&path).unwrap();
    let err = migrate_with(&mut conn, &path, &mut failing).unwrap_err();
    assert!(err.to_string().contains("boom"));
    drop(conn);

    let v: i64 = Connection::open(&path)
        .unwrap()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, 5, "a failed migration keeps version 5");
    assert_eq!(
        dump_all(&path),
        before,
        "rollback leaves every row identical"
    );

    // Subsequent open recovers cleanly.
    let db = SqliteStore::open_file(&path).unwrap();
    assert!(db.sources().unwrap().iter().all(|s| is_uuid(&s.id)));
}

#[test]
fn a_failed_legacy_json_remint_during_open_at_leaves_no_db_and_touches_no_json() {
    let d = dir("legacy-rollback");
    let json_path = d.join("store.json");
    let json = JsonStore::new(json_path.clone());
    json.save(&sample()).unwrap();
    let before = std::fs::read(&json_path).unwrap();

    let mut calls = 0;
    let err = SqliteStore::open_at_with(&json_path, &mut || {
        calls += 1;
        if calls > 1 {
            return Err(StoreError::Invalid {
                path: "test".into(),
                reason: "boom".into(),
            });
        }
        Ok("00000000-0000-4000-8000-000000000001".into())
    })
    .unwrap_err();
    assert!(err.to_string().contains("boom"));
    assert!(
        !SqliteStore::db_path_for(&json_path).exists(),
        "failed import creates no database file"
    );
    assert_eq!(
        std::fs::read(&json_path).unwrap(),
        before,
        "legacy JSON untouched"
    );
}

#[test]
fn remove_source_writes_source_tombstone_and_readd_mints_fresh_uuid() {
    let db = SqliteStore::open_file(&dir("src-tombstone").join("store.db")).unwrap();
    let src = db
        .add_source("ics_file", "/tmp/cal.ics", None, "Cal", 100)
        .unwrap();
    assert!(
        is_uuid(&src.id),
        "newly added source id is UUIDv4: {}",
        src.id
    );
    assert!(db.remove_source(&src.id, 5_000).unwrap());

    let stones = db.tombstones().unwrap();
    assert_eq!(stones.len(), 1);
    assert_eq!(stones[0].id, src.id);
    assert_eq!(stones[0].kind, "source");
    assert_eq!(stones[0].deleted_at, 5_000);
    assert_eq!(stones[0].device_id, db.device_id());

    // Re-adding the same locator creates a distinct fresh UUID, never
    // colliding with the removed source's tombstone.
    let readded = db
        .add_source("ics_file", "/tmp/cal.ics", None, "Cal", 6_000)
        .unwrap();
    assert!(is_uuid(&readded.id));
    assert_ne!(readded.id, src.id);
}

#[test]
fn migration_v6_to_v7_and_sync_merge_preserve_local_cred_and_conflicts() {
    let path = dir("v6-v7").join("store.db");
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(SCHEMA_V1).unwrap();
        conn.execute_batch(SCHEMA_V2).unwrap();
        conn.execute_batch(SCHEMA_V4).unwrap();
        conn.execute_batch(SCHEMA_V5).unwrap();
        conn.execute(
            "INSERT INTO external_sources(id, kind, locator, project_id, label,
                 cred_ref, cred_username, created_at, updated_at, device_id)
             VALUES ('11111111-1111-4111-8111-111111111111', 'caldav', 'https://cal.test/1/', NULL, 'Cal',
                 'caldav/11111111-1111-4111-8111-111111111111', 'alice', 10, 10, 'dev-a'),
                    ('22222222-2222-4222-8222-222222222222', 'caldav', 'https://cal.test/2/', NULL, 'Del',
                 'caldav/22222222-2222-4222-8222-222222222222', 'bob', 10, 10, 'dev-a')",
            [],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 6).unwrap();
    }
    let db = SqliteStore::open_file(&path).unwrap();
    let v: i64 = db
        .lock()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, SCHEMA_VERSION);

    db.set_sync_folder("/tmp/sync").unwrap();
    assert_eq!(
        db.sync_config().unwrap().folder.as_deref(),
        Some("/tmp/sync")
    );

    let write = SyncMergeWrite {
        upsert_sources: vec![ExternalSourceRow {
            source: ExternalSource {
                id: "11111111-1111-4111-8111-111111111111".into(),
                kind: "caldav".into(),
                locator: "https://cal.test/1/".into(),
                project_id: None,
                label: "Renamed remotely".into(),
                cred_ref: None,
                cred_username: None,
            },
            created_at: 10,
            updated_at: 200,
            device_id: "dev-b".into(),
        }],
        delete_sources: vec!["22222222-2222-4222-8222-222222222222".into()],
        new_conflicts: vec![SyncConflictRow {
            id: "cccccccc-0000-4000-8000-000000000001".into(),
            kind: "project".into(),
            record_id: "pppppppp-0000-4000-8000-000000000001".into(),
            recorded_at: 300,
            loser_updated_at: 150,
            loser_device_id: db.device_id().into(),
            winner_updated_at: 250,
            winner_device_id: "dev-b".into(),
            loser_payload: r#"{"kind":"project","id":"pppppppp-0000-4000-8000-000000000001","name":"Local","colour":null,"archived":false,"created_at":100,"updated_at":150,"device_id":"d"}"#.into(),
            restored_at: None,
        }],
        upsert_peers: vec![SyncPeerRow {
            device_id: "dev-b".into(),
            last_published_at: 250,
            last_merged_through: 50,
            last_seen_at: 300,
            quarantined: false,
            last_warning: None,
        }],
        merged_through: Some(250),
        last_sync_at: Some(300),
        last_error: Some(None),
        ..Default::default()
    };

    let purged = db.apply_sync_merge(&write).unwrap();
    assert_eq!(
        purged,
        vec!["caldav/22222222-2222-4222-8222-222222222222".to_string()]
    );

    let kept = db
        .source("11111111-1111-4111-8111-111111111111")
        .unwrap()
        .unwrap();
    assert_eq!(kept.label, "Renamed remotely");
    assert_eq!(
        kept.cred_ref.as_deref(),
        Some("caldav/11111111-1111-4111-8111-111111111111"),
        "local OS credential pointer must survive remote source update"
    );
    assert_eq!(kept.cred_username.as_deref(), Some("alice"));

    assert_eq!(db.sync_conflicts(false).unwrap().len(), 1);
    assert_eq!(db.sync_peers().unwrap().len(), 1);

    // Restoring the conflict re-saves the project and marks the journal row restored.
    db.restore_sync_conflict(
        "cccccccc-0000-4000-8000-000000000001",
        400,
        &RestoredRecord::Project(Project {
            id: "pppppppp-0000-4000-8000-000000000001".into(),
            name: "Local".into(),
            colour: None,
            archived: false,
        }),
    )
    .unwrap();
    assert!(db.sync_conflicts(false).unwrap().is_empty());
    assert_eq!(db.sync_conflicts(true).unwrap()[0].restored_at, Some(400));
    assert_eq!(db.load().unwrap().projects[0].name, "Local");

    // Unpairing clears sync config & peers but keeps the conflict journal and data.
    db.clear_sync_config().unwrap();
    assert_eq!(db.sync_config().unwrap().folder, None);
    assert!(db.sync_peers().unwrap().is_empty());
    assert_eq!(db.sync_conflicts(true).unwrap().len(), 1);
    assert_eq!(db.load().unwrap().projects.len(), 1);
}

#[test]
fn migration_v7_to_v8_backfills_confirmed_entries_and_dedups_recurring_occurrences() {
    let path = dir("v7-to-v8").join("store.db");
    let src_id = "11111111-1111-4111-8111-111111111111";
    let proj_id = "22222222-2222-4222-8222-222222222222";
    let entry_id = "33333333-3333-4333-8333-333333333333";

    {
        let mut conn = Connection::open(&path).unwrap();
        let tx = conn.transaction().unwrap();
        tx.execute_batch(SCHEMA_V1).unwrap();
        tx.execute_batch(SCHEMA_V2).unwrap();
        tx.execute_batch("PRAGMA user_version = 3;").unwrap();
        tx.execute_batch(SCHEMA_V4).unwrap();
        tx.execute_batch(SCHEMA_V5).unwrap();
        tx.execute_batch("PRAGMA user_version = 6;").unwrap();
        tx.execute_batch(SCHEMA_V7).unwrap();
        tx.execute(
            "INSERT INTO projects(id, name, created_at, updated_at, device_id)
             VALUES (?1, 'Work', 1, 1, 'd')",
            params![proj_id],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO entries(id, project_id, description, started_at, ended_at, source, created_at, updated_at, device_id)
             VALUES (?1, ?2, 'Standup', 1000, 2000, 2, 10, 10, 'd')",
            params![entry_id, proj_id],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO external_sources(id, kind, locator, label, created_at, updated_at, device_id)
             VALUES (?1, 'ics_file', '/tmp/work.ics', 'Work', 1, 1, 'd')",
            params![src_id],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO suggestions(id, source_id, external_uid, kind, title, started_at, ended_at, status, entry_id, fetched_at, decided_at)
             VALUES ('sg-1', ?1, 'standup@cal', 'event', 'Standup', 1000, 2000, 'confirmed', ?2, 5, 10)",
            params![src_id, entry_id],
        )
        .unwrap();
        tx.commit().unwrap();
    }

    let db = SqliteStore::open_file(&path).unwrap();
    let v: i64 = db
        .lock()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, SCHEMA_VERSION);

    let rows = db.load_sync_rows().unwrap();
    assert_eq!(rows.entries[0].external_source_id.as_deref(), Some(src_id));
    assert_eq!(rows.entries[0].external_uid.as_deref(), Some("standup@cal"));
    assert_eq!(rows.entries[0].external_started_at, Some(1000));

    // Normal time edit preserves `external_started_at = 1000` so re-fetch still dedups occ 1.
    let mut store = db.load().unwrap();
    store.entries[0].started_at = 1200;
    let rec = Journal::between(&db.load().unwrap(), &store);
    db.apply(&rec, 20).unwrap();

    // Wipe suggestion cache as on another device: occ 1 is dedupped against `entries`,
    // while recurring occ 2 (`started_at = 86_401_000`) still surfaces.
    db.lock().execute("DELETE FROM suggestions", []).unwrap();
    let items = vec![
        ExternalItem {
            uid: "standup@cal".into(),
            kind: ExternalKind::Event,
            title: "Standup".into(),
            started_at: 1000,
            ended_at: 2000,
            recurring: true,
        },
        ExternalItem {
            uid: "standup@cal".into(),
            kind: ExternalKind::Event,
            title: "Standup".into(),
            started_at: 86_401_000,
            ended_at: 86_402_000,
            recurring: true,
        },
    ];
    assert_eq!(db.upsert_suggestions(src_id, &items, 30).unwrap(), 1);
    let pending = db.suggestions(true).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].started_at, 86_401_000);

    // CalDAV reconcile path skips confirmed occ 1 as well.
    db.lock().execute("DELETE FROM suggestions", []).unwrap();
    let counts = db
        .reconcile_caldav_resource(src_id, "/cal/standup.ics", &items, 40)
        .unwrap();
    assert_eq!(counts.inserted, 1);
    assert_eq!(db.suggestions(true).unwrap()[0].started_at, 86_401_000);
}

#[test]
fn revision_starts_at_one_increments_on_mutations_and_persists_across_reopen() {
    let path = dir("revision").join("store.db");
    let db = SqliteStore::open_file(&path).unwrap();
    assert_eq!(db.revision().unwrap(), 1);

    // Empty apply returns current revision without bumping.
    assert_eq!(db.apply(&Journal::default(), 100).unwrap(), 1);
    assert_eq!(db.revision().unwrap(), 1);

    // save_all bumps revision.
    let before = sample();
    db.save_all(&before, 1_000).unwrap();
    assert_eq!(db.revision().unwrap(), 2);

    // Non-empty apply bumps revision and returns the new revision.
    let mut after = before.clone();
    after.entries[0].description = "changed".into();
    let rev = db.apply(&Journal::between(&before, &after), 2_000).unwrap();
    assert_eq!(rev, 3);
    assert_eq!(db.revision().unwrap(), 3);

    // Empty apply again stays at 3.
    assert_eq!(db.apply(&Journal::default(), 2_500).unwrap(), 3);
    assert_eq!(db.revision().unwrap(), 3);

    // Source mutations bump only when state actually changes (where conditional).
    let src = db
        .add_source("caldav", "https://cal.test/u/", None, "Cal", 3_000)
        .unwrap();
    assert_eq!(db.revision().unwrap(), 4);
    // Duplicate add_source is a no-op -> revision unchanged.
    db.add_source("caldav", "https://cal.test/u/", None, "Ignored", 3_100)
        .unwrap();
    assert_eq!(db.revision().unwrap(), 4);

    assert!(
        db.set_source_credential_ref(&src.id, "caldav/1", "alice")
            .unwrap()
    );
    assert_eq!(db.revision().unwrap(), 5);
    assert!(!db.set_source_credential_ref("missing", "r", "u").unwrap());
    assert_eq!(db.revision().unwrap(), 5);

    assert!(db.clear_source_credential_ref(&src.id).unwrap());
    assert_eq!(db.revision().unwrap(), 6);
    assert!(!db.clear_source_credential_ref("missing").unwrap());
    assert_eq!(db.revision().unwrap(), 6);

    db.update_source(
        &src.id,
        "caldav",
        "https://cal.test/u/",
        None,
        "Cal 2",
        3_200,
    )
    .unwrap()
    .unwrap();
    assert_eq!(db.revision().unwrap(), 7);
    assert!(
        db.update_source("missing", "caldav", "x", None, "X", 3_300)
            .unwrap()
            .is_none()
    );
    assert_eq!(db.revision().unwrap(), 7);

    let item = ExternalItem {
        uid: "ev1".into(),
        kind: ExternalKind::Event,
        title: "Standup".into(),
        started_at: 10_000,
        ended_at: 20_000,
        recurring: false,
    };
    db.upsert_suggestions(&src.id, std::slice::from_ref(&item), 3_400)
        .unwrap();
    assert_eq!(db.revision().unwrap(), 8);

    let sg = db.suggestions(true).unwrap().pop().unwrap();
    assert!(
        db.decide_suggestion(&sg.id, "confirmed", None, 3_500)
            .unwrap()
    );
    assert_eq!(db.revision().unwrap(), 9);
    assert!(
        !db.decide_suggestion(&sg.id, "dismissed", None, 3_600)
            .unwrap()
    );
    assert_eq!(db.revision().unwrap(), 9);

    db.link_confirmed_entry(&sg.id, "e1", &src.id, "ev1", 10_000)
        .unwrap();
    assert_eq!(db.revision().unwrap(), 10);

    let item2 = ExternalItem {
        uid: "ev2".into(),
        kind: ExternalKind::Event,
        title: "Sync".into(),
        started_at: 30_000,
        ended_at: 40_000,
        recurring: false,
    };
    db.reconcile_caldav_resource(&src.id, "/cal/a.ics", &[item2], 3_700)
        .unwrap();
    assert_eq!(db.revision().unwrap(), 11);

    assert_eq!(
        db.withdraw_caldav_resource(&src.id, "/cal/a.ics").unwrap(),
        1
    );
    assert_eq!(db.revision().unwrap(), 12);
    assert_eq!(
        db.withdraw_caldav_resource(&src.id, "/cal/a.ics").unwrap(),
        0
    );
    assert_eq!(db.revision().unwrap(), 12);

    assert!(db.remove_source(&src.id, 3_800).unwrap());
    assert_eq!(db.revision().unwrap(), 13);
    assert!(!db.remove_source(&src.id, 3_900).unwrap());
    assert_eq!(db.revision().unwrap(), 13);

    // Sync mutations bump revision.
    db.set_sync_folder("/tmp/sync").unwrap();
    assert_eq!(db.revision().unwrap(), 14);
    db.record_sync_status(Some(4_000), Some(None), Some(false))
        .unwrap();
    assert_eq!(db.revision().unwrap(), 15);
    db.apply_sync_merge(&SyncMergeWrite {
        new_conflicts: vec![SyncConflictRow {
            id: "cccccccc-0000-4000-8000-000000000001".into(),
            kind: "project".into(),
            record_id: "p1".into(),
            recorded_at: 4_100,
            loser_updated_at: 100,
            loser_device_id: "dev".into(),
            winner_updated_at: 200,
            winner_device_id: "dev-2".into(),
            loser_payload: "{}".into(),
            restored_at: None,
        }],
        ..Default::default()
    })
    .unwrap();
    assert_eq!(db.revision().unwrap(), 16);
    db.restore_sync_conflict(
        "cccccccc-0000-4000-8000-000000000001",
        4_200,
        &RestoredRecord::Project(Project {
            id: "p1".into(),
            name: "Work".into(),
            colour: None,
            archived: false,
        }),
    )
    .unwrap();
    assert_eq!(db.revision().unwrap(), 17);
    db.clear_sync_config().unwrap();
    assert_eq!(db.revision().unwrap(), 18);

    // Revision persists across open_file restart.
    drop(db);
    let reopened = SqliteStore::open_file(&path).unwrap();
    assert_eq!(reopened.revision().unwrap(), 18);
}
