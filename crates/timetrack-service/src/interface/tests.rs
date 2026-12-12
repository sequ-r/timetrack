/* service/interface/tests.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

use super::*;
use std::path::PathBuf;
use timetrack_core::{EntrySource, RuleError};

/// The SQLite store for a legacy-shaped `store.json` test path: the
/// database lands beside it as `store.db`, exactly as in production
/// (§17), so `path` below still names the JSON name tests have always
/// used for "the store over there".
fn store_at(path: PathBuf) -> SqliteStore {
    SqliteStore::open_at(&path).unwrap()
}

fn service(name: &str) -> (EntryService, PathBuf) {
    let dir = std::env::temp_dir().join(format!("tt-svc-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("store.json");
    (EntryService::new(store_at(path.clone())).unwrap(), path)
}

fn project(svc: &EntryService) -> ProjectView {
    if let Some(p) = svc.snapshot().projects.first() {
        return p.clone();
    }
    svc.add_project("Work").unwrap()
}

// --- persistence ---

#[test]
fn an_entry_persists_across_restart() {
    let (svc, path) = service("restart");
    let p = project(&svc);
    let now = now_ms();
    svc.add(&p.id, "writing", now - 3_600_000, now).unwrap();

    // A fresh service over the same file must see the entry.
    let reopened = EntryService::new(store_at(path)).unwrap();
    let snap = reopened.snapshot();
    assert_eq!(snap.entries.len(), 1);
    assert_eq!(snap.entries[0].description, "writing");
}

#[test]
fn a_failed_save_rolls_the_mutation_back() {
    // #100: memory must match disk after a save failure, so the entry
    // the client was told failed must not linger in snapshots. Since
    // §17 the mutation path is one SQLite transaction, so the failure
    // is injected as a real write lock: a second connection holds an
    // open write transaction and SQLite itself refuses the service.
    let (svc, path) = service("save-failure-rollback");
    let p = project(&svc);
    let now = now_ms();
    svc.add(&p.id, "kept", now - 3_600_000, now).unwrap();

    let db_path = SqliteStore::db_path_for(&path);
    let mut locker = rusqlite::Connection::open(&db_path).unwrap();
    let lock_tx = locker.transaction().unwrap();
    lock_tx
        .execute(
            "INSERT INTO meta(key, value) VALUES ('lock_probe', '1')
             ON CONFLICT(key) DO NOTHING",
            [],
        )
        .unwrap();
    let failed = svc.add(&p.id, "doomed", now - 1_800_000, now);
    drop(lock_tx);
    drop(locker);

    assert!(
        matches!(failed, Err(ServiceError::Storage(_))),
        "client must get a storage error, got: {failed:?}"
    );
    let snap = svc.snapshot();
    assert_eq!(snap.entries.len(), 1, "rolled-back entry must not show");
    assert_eq!(snap.entries[0].description, "kept");

    // Disk agrees, and the service still works once writes recover.
    let reopened = EntryService::new(store_at(path)).unwrap();
    assert_eq!(reopened.snapshot().entries.len(), 1);
    svc.add(&p.id, "after", now - 1_800_000, now).unwrap();
    assert_eq!(svc.snapshot().entries.len(), 2);
}

#[test]
fn changed_subscribers_are_notified_only_by_successful_mutations() {
    // §16: the socket transport's Changed is notified from the
    // mutation funnel, so it fires once per persisted mutation and
    // never for a refusal -- on either transport, since both call
    // these same methods.
    let (svc, _) = service("changed-notify");
    let p = project(&svc);
    let rx = svc.subscribe_changed();
    let now = now_ms();
    let before_rev = svc.snapshot().revision;
    svc.add(&p.id, "kept", now, now + 1).unwrap();
    let rev = rx.try_recv().expect("a persisted mutation notifies");
    assert!(rev > before_rev);
    assert!(
        svc.add(&p.id, "bad", now + 1, now).is_err(),
        "setup: a refusal to not-notify with"
    );
    assert!(rx.try_recv().is_err(), "a refused mutation must not notify");
}

#[test]
fn ids_do_not_collide_after_restart() {
    let (svc, path) = service("ids");
    let p = project(&svc);
    let now = now_ms();
    for i in 0..3 {
        svc.add(&p.id, &format!("t{i}"), now, now + 1).unwrap();
    }
    let reopened = EntryService::new(store_at(path)).unwrap();
    let added = reopened.add(&p.id, "after restart", now, now + 1).unwrap();

    let ids: Vec<String> = reopened
        .snapshot()
        .entries
        .iter()
        .map(|e| e.id.clone())
        .collect();
    assert_eq!(
        ids.iter().filter(|id| **id == added.id).count(),
        1,
        "id {} collided with an existing entry: {ids:?}",
        added.id
    );
}

#[test]
fn a_legacy_json_store_is_imported_on_first_start() {
    // §17: a v1 store (checkpoint + journal) is imported by the first
    // SQLite open, served identically, and left byte-identical on
    // disk as the backup/rollback -- including across restarts,
    // which must never re-import over newer database state.
    use timetrack_core::JsonStore as LegacyStore;
    let dir = std::env::temp_dir().join("tt-svc-legacy-import");
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("store.json");
    let legacy = LegacyStore::new(path.clone());
    let mut data = Store {
        version: core::STORE_VERSION,
        projects: vec![timetrack_core::Project {
            id: "p1".into(),
            name: "General".into(),
            colour: None,
            archived: false,
        }],
        entries: vec![],
    };
    legacy.save(&data).unwrap();
    data.entries.push(timetrack_core::Entry {
        id: "e1".into(),
        project_id: "p1".into(),
        description: "from json".into(),
        started_at: 1_000,
        ended_at: 61_000,
        source: EntrySource::Manual,
        note: None,
    });
    let empty = Store {
        version: core::STORE_VERSION,
        projects: data.projects.clone(),
        entries: vec![],
    };
    legacy
        .append(&core::Journal::between(&empty, &data))
        .unwrap();
    let json_before = std::fs::read(&path).unwrap();
    let journal_before = std::fs::read(legacy.journal_path()).unwrap();

    let svc = EntryService::new(store_at(path.clone())).unwrap();
    let snap = svc.snapshot();
    assert_eq!(snap.entries.len(), 1);
    assert_eq!(snap.entries[0].description, "from json");
    assert!(
        SqliteStore::db_path_for(&path).exists(),
        "the database is created beside the JSON store"
    );

    let p = project(&svc);
    let now = now_ms();
    svc.add(&p.id, "in sqlite", now, now + 1).unwrap();
    drop(svc);
    let reopened = EntryService::new(store_at(path.clone())).unwrap();
    assert_eq!(
        reopened.snapshot().entries.len(),
        2,
        "restart serves the database, never re-imports the JSON"
    );
    assert_eq!(std::fs::read(&path).unwrap(), json_before);
    assert_eq!(
        std::fs::read(legacy.journal_path()).unwrap(),
        journal_before
    );
}

#[test]
fn a_missing_database_and_missing_json_is_a_fresh_usable_store() {
    // No import source and no database: the seed path must still
    // persist into SQLite, so a second start sees the seed project.
    // (No `store.json` is created any more.)
    let (svc, path) = service("fresh-sqlite");
    assert!(!path.exists(), "nothing writes store.json any more");
    let p = project(&svc);
    assert_eq!(p.name, "General");
    drop(svc);
    let reopened = EntryService::new(store_at(path)).unwrap();
    assert_eq!(reopened.snapshot().projects.len(), 1);
    assert_eq!(reopened.snapshot().projects[0].name, "General");
}

// --- the four methods ---

#[test]
fn method_one_takes_an_explicit_interval() {
    let (svc, _) = service("m1");
    let p = project(&svc);
    let e = svc.add(&p.id, "explicit", 0, 3_600_000).unwrap();
    assert_eq!(e.duration_ms(), 3_600_000);
    assert_eq!(e.ended_at, 3_600_000);
}

#[test]
fn method_two_ends_now() {
    let (svc, _) = service("m2");
    let p = project(&svc);
    let before = now_ms();
    let e = svc.add_duration(&p.id, "an hour", 3_600_000).unwrap();
    let after = now_ms();
    assert!(e.ended_at >= before && e.ended_at <= after);
    assert_eq!(e.duration_ms(), 3_600_000);
}

#[test]
fn method_three_ends_in_the_past() {
    let (svc, _) = service("m3");
    let p = project(&svc);
    let e = svc
        .add_duration_ending(&p.id, "earlier", 3_600_000, 86_400_000)
        .unwrap();
    assert_eq!(e.ended_at, 86_400_000);
    assert_eq!(e.started_at, 86_400_000 - 3_600_000);
}

#[test]
fn method_four_is_its_own_undoable_entry() {
    let (svc, _) = service("m4");
    let p = project(&svc);
    let a = svc.quick_add(&p.id, 15 * 60_000).unwrap();
    let b = svc.quick_add(&p.id, 15 * 60_000).unwrap();
    assert_ne!(a.id, b.id, "each tap is a separate entry");
    assert_eq!(svc.snapshot().entries.len(), 2);

    svc.undo_quick_add(&a.id).unwrap();
    let snap = svc.snapshot();
    assert_eq!(snap.entries.len(), 1);
    assert_eq!(snap.entries[0].id, b.id, "only the quick-added one went");
}

#[test]
fn undo_refuses_a_hand_entered_entry() {
    let (svc, _) = service("undo-guard");
    let p = project(&svc);
    let e = svc.add(&p.id, "typed by hand", 0, 1000).unwrap();
    assert!(svc.undo_quick_add(&e.id).is_err());
    assert_eq!(svc.snapshot().entries.len(), 1, "nothing was deleted");
}

#[test]
fn a_rejected_interval_stores_nothing() {
    let (svc, _) = service("rejected");
    let p = project(&svc);
    assert!(svc.add(&p.id, "backwards", 5_000, 1_000).is_err());
    assert!(svc.snapshot().entries.is_empty());
}

#[test]
fn refusals_keep_their_type() {
    // The funnel must not flatten errors back to strings: the socket
    // transport encodes the typed refusal, so clients can match on it.
    let (svc, _) = service("typed-refusal");
    let p = project(&svc);
    assert_eq!(
        svc.add(&p.id, "backwards", 5_000, 1_000).unwrap_err(),
        ServiceError::Rule(RuleError::NegativeDuration)
    );
    assert_eq!(
        svc.undo_quick_add("nope").unwrap_err(),
        ServiceError::Rule(RuleError::UnknownEntry("nope".into()))
    );
    assert_eq!(
        svc.export_csv("everything").unwrap_err(),
        ServiceError::UnknownExportScope("everything".into())
    );
}

// --- editing preserves data ---

#[test]
fn shortening_moves_an_endpoint_without_deleting() {
    let (svc, _) = service("shorten");
    let p = project(&svc);
    let e = svc.add(&p.id, "too long", 0, 3_600_000).unwrap();
    let shorter = svc.set_times(&e.id, 0, 1_800_000).unwrap();
    assert_eq!(shorter.duration_ms(), 1_800_000);
    assert_eq!(svc.snapshot().entries.len(), 1, "the entry is still there");
}

#[test]
fn delete_is_explicit_and_removes_exactly_one() {
    let (svc, _) = service("delete");
    let p = project(&svc);
    let a = svc.quick_add(&p.id, 5 * 60_000).unwrap();
    let b = svc.quick_add(&p.id, 5 * 60_000).unwrap();
    svc.delete_entry(&a.id).unwrap();
    let snap = svc.snapshot();
    assert_eq!(snap.entries.len(), 1);
    assert_eq!(snap.entries[0].id, b.id);
}

#[test]
fn deleting_an_unknown_id_is_an_error() {
    let (svc, _) = service("delete-unknown");
    assert!(svc.delete_entry("nope").is_err());
}

#[test]
fn split_halves_get_distinct_ids() {
    // Pins the service wiring: `split` must mint the second half from the
    // id counter, so splitting twice cannot collide.
    let (svc, _) = service("splitids");
    let p = project(&svc);
    let now = now_ms();
    let e = svc.add(&p.id, "long", now - 3_600_000, now).unwrap();
    let (a, b) = svc.split(&e.id, now - 1_800_000).unwrap();
    assert_ne!(a.id, b.id);
    let (c, d) = svc.split(&a.id, now - 2_700_000).unwrap();
    assert_ne!(c.id, d.id);
    // The store itself must hold no id twice: the first half keeps its id
    // by design, so uniqueness is a property of the store, not of the
    // returned pairs.
    let snap = svc.snapshot();
    let ids: Vec<&str> = snap.entries.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids.len(), 3);
    let mut seen = std::collections::HashSet::new();
    for id in ids {
        assert!(seen.insert(id), "duplicate id {id}");
    }
}

#[test]
fn merge_with_itself_is_an_error_not_a_panic() {
    let (svc, _) = service("mergeself");
    let p = project(&svc);
    let now = now_ms();
    let e = svc.add(&p.id, "one", now - 1_000, now).unwrap();
    let err = svc.merge(&[e.id.clone(), e.id.clone()]);
    assert!(err.is_err(), "must refuse, not panic");
    assert_eq!(svc.snapshot().entries.len(), 1);
}

// --- aggregation lands in the service ---

#[test]
fn the_snapshot_carries_week_and_month_totals() {
    let (svc, _) = service("totals");
    let p = project(&svc);
    let now = now_ms();
    svc.add(&p.id, "this week", now - 3_600_000, now).unwrap();
    let snap = svc.snapshot();
    assert_eq!(snap.week.total_ms, 3_600_000);
    assert_eq!(snap.month.total_ms, 3_600_000);
    assert_eq!(snap.total_ms, 3_600_000);
    assert_eq!(snap.week.per_project.get(&p.id), Some(&3_600_000));
}

#[test]
fn the_snapshot_carries_all_time_totals_per_project() {
    // The Projects tab reads its all-time column from here instead of
    // re-summing the snapshot's entries, so the two must agree exactly.
    let (svc, _) = service("all-totals");
    let p = project(&svc);
    let q = svc.add_project("Other").unwrap();
    let now = now_ms();
    svc.add(&p.id, "one hour", now - 3_600_000, now).unwrap();
    svc.add(&p.id, "half hour", now - 1_800_000, now).unwrap();
    svc.add(&q.id, "quarter hour", now - 900_000, now).unwrap();
    let snap = svc.snapshot();
    assert_eq!(snap.all.total_ms, snap.total_ms);
    assert_eq!(snap.all.total_ms, 3_600_000 + 1_800_000 + 900_000);
    assert_eq!(snap.all.entry_count, snap.entries.len());
    assert_eq!(snap.all.per_project.get(&p.id), Some(&5_400_000));
    assert_eq!(snap.all.per_project.get(&q.id), Some(&900_000));
    // And the per-project figures match the entries themselves, so a
    // client summing the full entry list would arrive at the same row.
    for (id, ms) in &snap.all.per_project {
        let sum: i64 = snap
            .entries
            .iter()
            .filter(|e| &e.project_id == id)
            .map(|e| e.duration_ms())
            .sum();
        assert_eq!(&sum, ms, "project {id} disagrees with its entries");
    }
}

#[test]
fn a_day_over_24h_is_reported_without_being_rejected() {
    let (svc, _) = service("over24");
    let p = project(&svc);
    let snap0 = svc.snapshot();
    let tz = core::Tz::from_snapshot(&snap0.tz).unwrap();
    let today = tz.day_of(now_ms());
    let base = tz.day_start(today);
    // Three overlapping 12h entries, all starting today.
    svc.add(&p.id, "a", base, base + 12 * 3_600_000).unwrap();
    svc.add(&p.id, "b", base + 6 * 3_600_000, base + 18 * 3_600_000)
        .unwrap();
    svc.add(&p.id, "c", base + 12 * 3_600_000, base + 24 * 3_600_000)
        .unwrap();
    let snap = svc.snapshot();
    assert_eq!(snap.week.total_ms, 36 * 3_600_000, "the data is kept");
    assert!(snap.over_24h_days.contains(&today), "and flagged: {snap:?}");
}

#[test]
fn archived_projects_keep_their_entries_in_totals() {
    let (svc, _) = service("archive");
    let p = project(&svc);
    let now = now_ms();
    svc.add(&p.id, "before archiving", now - 3_600_000, now)
        .unwrap();
    svc.set_archived(&p.id, true).unwrap();
    let snap = svc.snapshot();
    assert!(snap.projects[0].archived);
    assert_eq!(snap.week.total_ms, 3_600_000, "history is not rewritten");
}

#[test]
fn a_fresh_store_has_no_entries_but_one_project() {
    // The seeded project is deliberate: with none, the Home tab had
    // nothing to attribute time to and its quick-add buttons were inert on
    // a fresh install.
    let (svc, _) = service("fresh");
    let snap = svc.snapshot();
    assert!(snap.entries.is_empty());
    assert_eq!(snap.total_ms, 0);
    assert_eq!(snap.projects.len(), 1);
    assert_eq!(snap.projects[0].name, "General");
    assert!(!snap.projects[0].archived, "the seed must be selectable");
}

#[test]
fn the_seeded_project_is_persisted() {
    // Otherwise a restart would re-seed it and a rename would be lost.
    let (_svc, path) = service("seed-persist");
    let reopened = EntryService::new(store_at(path)).unwrap();
    let snap = reopened.snapshot();
    assert_eq!(snap.projects.len(), 1, "no duplicate seed after restart");
}

#[test]
fn an_existing_store_is_never_seeded_over() {
    // Archiving the only project and restarting must not resurrect it as a
    // fresh "General", which would rewrite the user's history.
    let (svc, path) = service("no-reseed");
    let p = svc.snapshot().projects[0].id.clone();
    svc.set_archived(&p, true).unwrap();
    let reopened = EntryService::new(store_at(path)).unwrap();
    let snap = reopened.snapshot();
    assert_eq!(snap.projects.len(), 1);
    assert!(snap.projects[0].archived, "must stay archived");
}

#[test]
fn time_can_be_added_to_a_fresh_store_without_creating_a_project_first() {
    // The regression this whole seed exists for.
    let (svc, _) = service("fresh-usable");
    let p = svc.snapshot().projects[0].id.clone();
    let e = svc.add_duration(&p, "", 15 * 60_000).unwrap();
    assert_eq!(e.duration_ms(), 15 * 60_000);
    assert_eq!(svc.snapshot().week.total_ms, 15 * 60_000);
}

// --- projects ---

#[test]
fn duplicate_project_names_are_refused() {
    let (svc, _) = service("dup");
    svc.add_project("Work").unwrap();
    assert!(svc.add_project("Work").is_err());
}

#[test]
fn blank_project_names_keep_the_core_rule_error() {
    use timetrack_core::RuleError;

    let (svc, _) = service("blank-project");
    let before = svc.snapshot().projects;
    assert_eq!(
        svc.add_project(" \t ").unwrap_err(),
        ServiceError::Rule(RuleError::BlankProjectName)
    );
    assert_eq!(svc.snapshot().projects, before);
}

#[test]
fn the_last_project_cannot_be_deleted() {
    // A fresh store is seeded with "General", so archiving it leaves
    // exactly one project and that one is undeletable.
    let (svc, _) = service("last-project");
    let seed = svc.snapshot().projects[0].id.clone();
    svc.set_archived(&seed, true).unwrap();
    assert_eq!(svc.snapshot().projects.len(), 1);
    assert!(svc.delete_project(&seed).is_err(), "last project");
}

#[test]
fn projects_rename_and_recolour_through_the_service() {
    let (svc, _) = service("update-project");
    let id = svc.snapshot().projects[0].id.clone();
    let renamed = svc.update_project(&id, "Deep Work", -1).unwrap();
    assert_eq!(renamed.name, "Deep Work");
    assert_eq!(renamed.colour, None, "negative keeps the colour");
    let recoloured = svc.update_project(&id, "", 0x2ea043).unwrap();
    assert_eq!(recoloured.name, "Deep Work", "empty keeps the name");
    assert_eq!(recoloured.colour, Some(0x2ea043));
    // -2 clears, and only -2 does: another negative still keeps (#104).
    assert_eq!(
        svc.update_project(&id, "", -7).unwrap().colour,
        Some(0x2ea043)
    );
    assert_eq!(svc.update_project(&id, "", -2).unwrap().colour, None);
    assert_eq!(svc.update_project(&id, "", -1).unwrap().colour, None);
    // Entries stay attributed across the rename.
    let snap = svc.snapshot();
    assert_eq!(snap.projects[0].name, "Deep Work");
}

#[test]
fn project_update_guards_are_typed() {
    use timetrack_core::RuleError;
    let (svc, _) = service("update-guards");
    svc.add_project("Other").unwrap();
    let id = svc.snapshot().projects[0].id.clone();
    assert_eq!(
        svc.update_project("nope", "X", -1).unwrap_err(),
        ServiceError::Rule(RuleError::UnknownProject("nope".into()))
    );
    assert_eq!(
        svc.update_project(&id, "   ", -1).unwrap_err(),
        ServiceError::Rule(RuleError::BlankProjectName)
    );
    assert_eq!(
        svc.update_project(&id, "Other", -1).unwrap_err(),
        ServiceError::Rule(RuleError::DuplicateProject("Other".into()))
    );
}

// --- timezone ---

#[test]
fn utc_parses_to_zero() {
    assert_eq!(core::Tz::parse("UTC"), Some(core::Tz::utc()));
    assert_eq!(core::Tz::parse("utc"), Some(core::Tz::utc()));
}

#[test]
fn fixed_offsets_parse() {
    assert_eq!(
        core::Tz::parse("UTC+2").map(|t| t.offset_at_ms(0)),
        Some(7_200_000)
    );
    assert_eq!(
        core::Tz::parse("UTC+05:30").map(|t| t.offset_at_ms(0)),
        Some(19_800_000)
    );
    assert_eq!(
        core::Tz::parse("UTC-5").map(|t| t.offset_at_ms(0)),
        Some(-18_000_000)
    );
    assert_eq!(
        core::Tz::parse("UTC-08:00").map(|t| t.offset_at_ms(0)),
        Some(-28_800_000)
    );
}

#[test]
fn a_named_zone_parses_via_the_tz_database() {
    // Previously this fell back to UTC and mis-bucketed near DST/week
    // boundaries; now it resolves per instant.
    let tz = core::Tz::parse("Europe/Rome").expect("Europe/Rome must parse");
    assert_eq!(tz.offset_at_ms(1_768_478_400_000), 3_600_000); // winter +1
    assert_eq!(tz.offset_at_ms(1_784_116_800_000), 7_200_000); // summer +2
}

#[test]
fn out_of_range_offsets_are_refused() {
    assert_eq!(core::Tz::parse("UTC+25"), None);
    assert_eq!(core::Tz::parse("UTC+2:99"), None);
}

#[test]
fn snapshot_carries_a_parseable_zone() {
    let (svc, _) = service("tz-name");
    let snap = svc.snapshot();
    let tz = core::Tz::from_snapshot(&snap.tz).unwrap();
    assert_eq!(tz.name(), snap.tz.as_str());
    assert_eq!(tz.offset_at_ms(now_ms()), snap.local_offset_ms);
}

#[test]
fn a_pinned_zone_survives_the_live_refresh() {
    // `new_with_tz` pins (#102): snapshots refresh a live service's
    // zone from the environment, but a pinned test zone must never be
    // replaced under the test, whatever the host zone is.
    let dir = std::env::temp_dir().join("tt-svc-tz-pinned");
    let _ = std::fs::remove_dir_all(&dir);
    let svc = EntryService::new_with_tz(store_at(dir.join("store.json")), core::Tz::utc()).unwrap();
    assert_eq!(svc.snapshot().tz, "UTC");
    assert_eq!(svc.snapshot().tz, "UTC");
}

#[test]
fn client_parsed_times_and_service_buckets_agree_across_both_dst_transitions() {
    // #102 acceptance: the client path (snapshot zone strictly
    // resolved, typed HH:MM through the one core parser) and the
    // service path (totals/exports bucketed by the service's zone)
    // must put the same entry in the same local day and week, on
    // both Rome transition days.
    let dir = std::env::temp_dir().join("tt-svc-dst-agree");
    let _ = std::fs::remove_dir_all(&dir);
    let rome = core::Tz::parse("Europe/Rome").unwrap();
    let svc = EntryService::new_with_tz(store_at(dir.join("store.json")), rome.clone()).unwrap();
    let p = svc.snapshot().projects.first().cloned().unwrap();

    for (day, label) in [
        ("2026-03-29", "spring_entry"),
        ("2026-10-25", "autumn_entry"),
    ] {
        // What a client does: take the snapshot's zone, parse the
        // typed wall clocks as of that day.
        let snap = svc.snapshot();
        let client_tz = core::Tz::from_snapshot(&snap.tz).unwrap();
        assert_eq!(client_tz, rome);
        let now = core::parse_anchor_day(day, "anchor", &client_tz).unwrap();
        let start = core::parse_moment("00:30", "start", now, &client_tz).unwrap();
        let end = core::parse_moment("09:30", "end", now, &client_tz).unwrap();
        svc.add(&p.id, label, start, end).unwrap();

        // The service buckets it into that day's week, renders the
        // typed wall clocks back, and keeps it out of the prior week.
        let csv = svc.export_csv_at("week", now).unwrap();
        assert!(csv.contains(label), "{day} week export:\n{csv}");
        assert!(
            csv.contains(&format!("{day}T00:30:00")),
            "{day} start wall clock:\n{csv}"
        );
        assert!(
            csv.contains(&format!("{day}T09:30:00")),
            "{day} end wall clock:\n{csv}"
        );
        let prior = svc
            .export_csv_at("week", now - 7 * timetrack_core::MS_PER_DAY)
            .unwrap();
        assert!(!prior.contains(label), "{day} prior week:\n{prior}");
        assert_eq!(rome.day_of(start), rome.day_of(now));
    }
}

#[test]
fn dst_boundary_buckets_correctly_for_a_named_zone() {
    // 2026-07-05 22:30 UTC is Sunday in UTC but Monday 00:30 in Rome
    // (CEST): the service pinned to Europe/Rome must bucket and render
    // it as Monday, not as the Sunday a UTC fallback would choose.
    let dir = std::env::temp_dir().join("tt-svc-dst-rome");
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("store.json");
    let rome = core::Tz::parse("Europe/Rome").unwrap();
    let svc = EntryService::new_with_tz(store_at(path), rome.clone()).unwrap();
    assert_eq!(svc.snapshot().tz, "Europe/Rome");
    let p = svc.snapshot().projects.first().cloned().unwrap();
    let utc_ms = 1_783_290_600_000; // 2026-07-05 22:30 UTC
    svc.add(&p.id, "late", utc_ms, utc_ms + 60_000).unwrap();

    let g = lock(&svc.inner);
    let rome_day = rome.day_of(utc_ms);
    let utc_day = core::Tz::utc().day_of(utc_ms);
    assert_ne!(rome_day, utc_day, "Sunday UTC vs Monday Rome");
    assert_eq!(
        core::week_totals(&g.data, rome_day, &rome).entry_count,
        1,
        "in Rome the entry is in the Monday week"
    );
    assert_eq!(
        core::week_totals(&g.data, utc_day, &rome).entry_count,
        0,
        "and not in the Sunday week"
    );
    drop(g);

    // Export renders the Rome wall-clock, not the UTC one.
    let csv = svc.export_csv("all").unwrap();
    assert!(
        csv.contains("2026-07-06T00:30:00"),
        "Rome local time, got:\n{csv}"
    );
}

#[test]
fn now_is_after_2020() {
    // A sanity check on the one place the service reads the clock.
    assert!(now_ms() > 1_577_836_800_000, "clock looks wrong");
}

// --- CSV export ---

#[test]
fn export_returns_a_header_and_one_row_per_entry() {
    let (svc, _) = service("export");
    let p = project(&svc);
    let now = now_ms();
    svc.add(&p.id, "review", now - 3_600_000, now).unwrap();
    let csv = svc.export_csv("all").unwrap();
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0], timetrack_core::CSV_HEADER);
    assert!(lines[1].contains("review"), "row: {}", lines[1]);
    assert!(lines[1].contains("01:00:00"), "row: {}", lines[1]);
}

#[test]
fn export_rejects_an_unknown_scope() {
    let (svc, _) = service("export-scope");
    assert!(svc.export_csv("everything").is_err());
}

fn utc_service(name: &str) -> EntryService {
    let dir = std::env::temp_dir().join(format!("tt-svc-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("store.json");
    EntryService::new_with_tz(store_at(path), core::Tz::utc()).unwrap()
}

#[test]
fn export_at_returns_the_chosen_week() {
    // ISO week 41 of 2026 runs Mon 5 Oct - Sun 11 Oct (UTC).
    let svc = utc_service("export-at-week");
    let p = svc.snapshot().projects.first().cloned().unwrap();
    svc.add(&p.id, "mon", 1_791_194_400_000, 1_791_198_000_000)
        .unwrap();
    svc.add(&p.id, "sun", 1_791_712_800_000, 1_791_716_400_000)
        .unwrap();
    svc.add(&p.id, "next", 1_791_799_200_000, 1_791_802_800_000)
        .unwrap();
    let csv = svc.export_csv_at("week", 1_791_460_800_000).unwrap();
    assert!(csv.contains("mon"), "chosen week must hold Monday:\n{csv}");
    assert!(csv.contains("sun"), "chosen week must hold Sunday:\n{csv}");
    assert!(!csv.contains("next"), "next week must not leak in:\n{csv}");
}

#[test]
fn export_at_returns_the_chosen_month() {
    let svc = utc_service("export-at-month");
    let p = svc.snapshot().projects.first().cloned().unwrap();
    svc.add(&p.id, "sep", 1_789_466_400_000, 1_789_470_000_000)
        .unwrap();
    svc.add(&p.id, "oct", 1_790_848_800_000, 1_790_852_400_000)
        .unwrap();
    let sep = svc.export_csv_at("month", 1_789_473_600_000).unwrap();
    assert!(sep.contains("sep"), "September must hold its entry:\n{sep}");
    assert!(
        !sep.contains("oct"),
        "October must not leak into September:\n{sep}"
    );
    let oct = svc.export_csv_at("month", 1_791_460_800_000).unwrap();
    assert!(oct.contains("oct"), "October must hold its entry:\n{oct}");
    assert!(
        !oct.contains("sep"),
        "September must not leak into October:\n{oct}"
    );
}

#[test]
fn export_at_all_ignores_the_anchor() {
    let svc = utc_service("export-at-all");
    let p = svc.snapshot().projects.first().cloned().unwrap();
    svc.add(&p.id, "sep", 1_789_466_400_000, 1_789_470_000_000)
        .unwrap();
    svc.add(&p.id, "oct", 1_790_848_800_000, 1_790_852_400_000)
        .unwrap();
    let a = svc.export_csv_at("all", 1_789_473_600_000).unwrap();
    let b = svc.export_csv_at("all", 1_791_460_800_000).unwrap();
    assert_eq!(a, b, "a stale anchor must never narrow a full export");
}

#[test]
fn export_at_rejects_an_unknown_scope_with_the_established_wording() {
    let svc = utc_service("export-at-scope");
    assert_eq!(
        svc.export_csv_at("everything", 0).unwrap_err(),
        ServiceError::UnknownExportScope("everything".into())
    );
    assert_eq!(
        svc.export_csv_at("everything", 0).unwrap_err().to_string(),
        "unknown export scope 'everything' (use week, month or all)"
    );
}

#[test]
fn export_scope_only_keeps_current_period_behaviour() {
    // The old scope-only call is the now-anchored wrapper: for `all`
    // (which ignores the anchor) it must byte-match the anchored call.
    let svc = utc_service("export-compat");
    let p = svc.snapshot().projects.first().cloned().unwrap();
    svc.add(&p.id, "sep", 1_789_466_400_000, 1_789_470_000_000)
        .unwrap();
    assert_eq!(
        svc.export_csv("all").unwrap(),
        svc.export_csv_at("all", 1_791_460_800_000).unwrap()
    );
    assert_eq!(
        svc.export_csv("everything").unwrap_err().to_string(),
        "unknown export scope 'everything' (use week, month or all)"
    );
}

#[test]
fn extreme_instants_are_refused_at_the_service_edge() {
    // #97/#98: raw i64s over the wire get the typed core refusal, fast,
    // and nothing is stored. All-time export keeps ignoring its anchor.
    let (svc, _) = service("extreme-instants");
    let p = project(&svc);
    assert_eq!(
        svc.add(&p.id, "x", 0, i64::MAX).unwrap_err(),
        ServiceError::Rule(RuleError::InstantOutOfRange(i64::MAX))
    );
    assert_eq!(
        svc.add_duration_ending(&p.id, "x", i64::MAX, i64::MIN)
            .unwrap_err(),
        ServiceError::Rule(RuleError::InstantOutOfRange(i64::MIN)),
        "the start subtraction is checked, not wrapped"
    );
    assert_eq!(
        svc.add_duration(&p.id, "x", i64::MIN).unwrap_err(),
        ServiceError::Rule(RuleError::InstantOutOfRange(i64::MAX))
    );
    for scope in ["week", "month"] {
        for anchor in [i64::MIN, i64::MAX] {
            assert_eq!(
                svc.export_csv_at(scope, anchor).unwrap_err(),
                ServiceError::Rule(RuleError::InstantOutOfRange(anchor)),
                "{scope} anchor {anchor}"
            );
        }
    }
    assert!(
        svc.export_csv_at("all", i64::MAX).is_ok(),
        "all time ignores the anchor, extremes included"
    );
    assert!(svc.snapshot().entries.is_empty());
    // Boundary instants are accepted end to end.
    svc.add(&p.id, "edge", core::MIN_INSTANT_MS, core::MIN_INSTANT_MS)
        .unwrap();
    svc.add(&p.id, "edge", core::MAX_INSTANT_MS, core::MAX_INSTANT_MS)
        .unwrap();
    assert_eq!(svc.snapshot().entries.len(), 2);
}

// --- description editing ---

#[test]
fn description_can_be_rewritten() {
    let (svc, _) = service("settext");
    let p = project(&svc);
    let now = now_ms();
    let e = svc.add(&p.id, "typo", now - 3_600_000, now).unwrap();
    let edited = svc.set_text(&e.id, "review").unwrap();
    assert_eq!(edited.description, "review");
    assert_eq!(svc.snapshot().entries[0].description, "review");
}

#[test]
fn editing_an_unknown_entry_is_an_error() {
    let (svc, _) = service("settext-unknown");
    assert!(svc.set_text("nope", "x").is_err());
}

// --- project reassignment ---

#[test]
fn an_entry_moves_to_another_project() {
    let (svc, _) = service("setproject");
    let p = project(&svc);
    let q = svc.add_project("Other").unwrap();
    let now = now_ms();
    let e = svc.add(&p.id, "movable", now - 3_600_000, now).unwrap();
    let moved = svc.set_project(&e.id, &q.id).unwrap();
    assert_eq!(moved.project_id, q.id);
    let snap = svc.snapshot();
    assert_eq!(
        snap.week.per_project.get(&q.id),
        Some(&3_600_000),
        "the time travels with the entry"
    );
    assert!(!snap.week.per_project.contains_key(&p.id));
}

#[test]
fn reassignment_names_unknown_ids() {
    use timetrack_core::RuleError;
    let (svc, _) = service("setproject-guards");
    let p = project(&svc);
    let now = now_ms();
    let e = svc.add(&p.id, "stays", now - 3_600_000, now).unwrap();
    assert_eq!(
        svc.set_project("nope", &p.id).unwrap_err(),
        ServiceError::Rule(RuleError::UnknownEntry("nope".into()))
    );
    assert_eq!(
        svc.set_project(&e.id, "nope").unwrap_err(),
        ServiceError::Rule(RuleError::UnknownProject("nope".into()))
    );
    assert_eq!(svc.snapshot().entries.len(), 1, "refusals move nothing");
}

// --- UUID identities and prefix resolution (ADR 0018) ---

#[test]
fn the_seed_and_new_ids_are_uuids() {
    let (svc, _) = service("uuid-seed");
    let snap = svc.snapshot();
    assert_eq!(snap.projects.len(), 1);
    assert!(
        timetrack_store::is_uuid(&snap.projects[0].id),
        "the seed project is a UUID: {}",
        snap.projects[0].id
    );
    let p = project(&svc);
    let now = now_ms();
    let e = svc.add(&p.id, "x", now, now + 1).unwrap();
    assert!(
        timetrack_store::is_uuid(&e.id),
        "entries mint UUIDs: {}",
        e.id
    );
    let q = svc.add_project("Second").unwrap();
    assert!(
        timetrack_store::is_uuid(&q.id),
        "projects mint UUIDs: {}",
        q.id
    );
}

#[test]
fn ids_minted_on_two_stores_never_collide() {
    // The point of ADR 0018: two stores creating independently must
    // not mint the same id, as the old counters did (both started
    // at e1/p1 and the seed was p1 on both).
    let (a, _) = service("uuid-a");
    let (b, _) = service("uuid-b");
    let pa = project(&a);
    let pb = project(&b);
    let now = now_ms();
    let mut ids = std::collections::HashSet::new();
    assert!(ids.insert(pa.id.clone()), "the seeds differ");
    assert!(ids.insert(pb.id.clone()), "the seeds differ");
    for (svc, p) in [(&a, &pa), (&b, &pb)] {
        for i in 0..25 {
            let e = svc.add(&p.id, &format!("t{i}"), now, now + 1).unwrap();
            assert!(ids.insert(e.id), "a minted entry id collided");
        }
        let q = svc.add_project("Extra").unwrap();
        assert!(ids.insert(q.id), "a minted project id collided");
    }
    assert_eq!(ids.len(), 2 + 2 * 26);
}

/// A store with pinned ids, so prefix tests never depend on random
/// UUIDs sharing a prefix: `aaaaaaaa-*` projects and `bbbbbbbb-*`
/// entries are ambiguous pairs, `cccccccc-*`/`dddddddd-*` unique.
fn ambiguous_store() -> Store {
    use timetrack_core::Project;
    Store {
        version: core::STORE_VERSION,
        projects: vec![
            Project {
                id: "aaaaaaaa-0000-4000-8000-000000000001".into(),
                name: "Work".into(),
                colour: None,
                archived: false,
            },
            Project {
                id: "aaaaaaaa-0000-4000-8000-000000000002".into(),
                name: "Home".into(),
                colour: None,
                archived: false,
            },
            Project {
                id: "cccccccc-0000-4000-8000-000000000001".into(),
                name: "Solo".into(),
                colour: None,
                archived: false,
            },
        ],
        entries: vec![
            timetrack_core::Entry {
                id: "bbbbbbbb-0000-4000-8000-000000000001".into(),
                project_id: "aaaaaaaa-0000-4000-8000-000000000001".into(),
                description: String::new(),
                started_at: 0,
                ended_at: 1,
                source: EntrySource::Manual,
                note: None,
            },
            timetrack_core::Entry {
                id: "bbbbbbbb-0000-4000-8000-000000000002".into(),
                project_id: "aaaaaaaa-0000-4000-8000-000000000002".into(),
                description: String::new(),
                started_at: 0,
                ended_at: 1,
                source: EntrySource::Manual,
                note: None,
            },
            timetrack_core::Entry {
                id: "dddddddd-0000-4000-8000-000000000001".into(),
                project_id: "cccccccc-0000-4000-8000-000000000001".into(),
                description: String::new(),
                started_at: 0,
                ended_at: 1,
                source: EntrySource::Manual,
                note: None,
            },
        ],
    }
}

/// A service over pinned ids (written verbatim, never minted).
fn service_with(name: &str, data: &Store) -> EntryService {
    let dir = std::env::temp_dir().join(format!("tt-svc-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("store.json");
    let store = store_at(path);
    store.save_all(data, 1_000).unwrap();
    EntryService::new(store).unwrap()
}

#[test]
fn unique_prefixes_resolve_through_the_service() {
    let svc = service_with("prefix-ok", &ambiguous_store());
    let p = svc.update_project("cccccccc", "Renamed", -1).unwrap();
    assert_eq!(p.id, "cccccccc-0000-4000-8000-000000000001");
    let e = svc.set_text("dddddddd", "edited").unwrap();
    assert_eq!(e.id, "dddddddd-0000-4000-8000-000000000001");
    // Creation onto a project prefix attributes to the full id.
    let now = now_ms();
    let e = svc.add("cccccccc", "new", now, now + 1).unwrap();
    assert_eq!(e.project_id, "cccccccc-0000-4000-8000-000000000001");
    // Undo by prefix removes the prefixed entry. All but the last
    // character: short enough to prove the prefix path, long enough
    // to be collision-proof against the other random ids.
    let q = svc.quick_add("cccccccc", 5 * 60_000).unwrap();
    svc.undo_quick_add(&q.id[..q.id.len() - 1]).unwrap();
    assert!(!svc.snapshot().entries.iter().any(|x| x.id == q.id));
}

#[test]
fn ambiguous_prefixes_refuse_without_mutating_or_notifying() {
    let svc = service_with("prefix-ambiguous", &ambiguous_store());
    let rx = svc.subscribe_changed();
    let before = svc.snapshot();
    assert_eq!(
        svc.set_text("bbbbbbbb", "x").unwrap_err(),
        ServiceError::Rule(RuleError::AmbiguousEntry("bbbbbbbb".into()))
    );
    assert_eq!(
        svc.update_project("aaaaaaaa", "X", -1).unwrap_err(),
        ServiceError::Rule(RuleError::AmbiguousProject("aaaaaaaa".into()))
    );
    assert_eq!(
        svc.add("aaaaaaaa", "x", 0, 1).unwrap_err(),
        ServiceError::Rule(RuleError::AmbiguousProject("aaaaaaaa".into()))
    );
    assert_eq!(
        svc.undo_quick_add("bbbbbbbb").unwrap_err(),
        ServiceError::Rule(RuleError::AmbiguousEntry("bbbbbbbb".into()))
    );
    assert_eq!(svc.snapshot(), before, "refusals change nothing");
    assert!(rx.try_recv().is_err(), "refusals notify nothing");
}

#[test]
fn add_source_resolves_prefixes_and_refuses_ambiguous_before_writing() {
    let svc = service_with("prefix-source", &ambiguous_store());
    let src = svc
        .add_source("ics_file", "/tmp/cal.ics", Some("cccccccc"), "Cal")
        .unwrap();
    assert_eq!(
        src.project_id.as_deref(),
        Some("cccccccc-0000-4000-8000-000000000001")
    );
    assert_eq!(
        svc.add_source("ics_file", "/tmp/other.ics", Some("aaaaaaaa"), "Other")
            .unwrap_err(),
        ServiceError::Rule(RuleError::AmbiguousProject("aaaaaaaa".into()))
    );
    assert_eq!(
        svc.sources().unwrap().len(),
        1,
        "the refusal registered nothing"
    );
}

#[test]
fn update_source_rewrites_and_reuses_registration_validation() {
    let svc = service_with("src-update", &ambiguous_store());
    let other = svc
        .add_source("ics_file", "/tmp/other.ics", None, "Other")
        .unwrap();
    let src = svc
        .add_source("ics_file", "/tmp/cal.ics", None, "Cal")
        .unwrap();

    // Unknown id, bad kind, empty locator, CalDAV password in URL:
    // the same refusals registration gives.
    assert_eq!(
        svc.update_source("src-nope", "ics_file", "/tmp/x.ics", None, "X")
            .unwrap_err()
            .to_string(),
        "no external source with id 'src-nope'"
    );
    assert_eq!(
        svc.update_source(&src.id, "bogus", "/tmp/x.ics", None, "X")
            .unwrap_err()
            .to_string(),
        "unknown source kind 'bogus' (use ics_file, ics_url, or caldav)"
    );
    assert_eq!(
        svc.update_source(&src.id, "ics_file", "   ", None, "X")
            .unwrap_err()
            .to_string(),
        "a source needs a file path or URL"
    );
    assert!(
        svc.update_source(&src.id, "caldav", "https://u:p@cal.test/x/", None, "X")
            .unwrap_err()
            .to_string()
            .contains("do not put a password in the source URL"),
    );
    // ...plus the edit's own: another source's identity refuses.
    assert_eq!(
        svc.update_source(&src.id, "ics_file", "/tmp/other.ics", None, "X")
            .unwrap_err()
            .to_string(),
        "a ics_file source for '/tmp/other.ics' already exists"
    );
    // Its own identity is not a duplicate; an empty label re-derives.
    let updated = svc
        .update_source(
            &src.id,
            "ics_url",
            "https://cal.test/cal.ics",
            Some("cccccccc"),
            "",
        )
        .unwrap();
    assert_eq!(updated.id, src.id);
    assert_eq!(updated.kind, "ics_url");
    assert_eq!(updated.locator, "https://cal.test/cal.ics");
    assert_eq!(
        updated.project_id.as_deref(),
        Some("cccccccc-0000-4000-8000-000000000001")
    );
    assert_eq!(updated.label, "cal.ics");
    // The untouched source reads back unchanged.
    assert_eq!(
        svc.sources()
            .unwrap()
            .into_iter()
            .find(|s| s.id == other.id)
            .unwrap()
            .label,
        "Other"
    );
}

#[test]
fn update_source_resolves_prefixes_and_refuses_ambiguous_before_writing() {
    let svc = service_with("src-update-prefix", &ambiguous_store());
    let src = svc
        .add_source("ics_file", "/tmp/cal.ics", None, "Cal")
        .unwrap();
    assert_eq!(
        svc.update_source(&src.id, "ics_file", "/tmp/cal.ics", Some("aaaaaaaa"), "Cal")
            .unwrap_err(),
        ServiceError::Rule(RuleError::AmbiguousProject("aaaaaaaa".into()))
    );
    let kept = svc.sources().unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].project_id, None, "the refusal mapped nothing");
}

#[test]
fn source_mutations_notify_but_refusals_and_noops_do_not() {
    let svc = service_with("src-notify", &ambiguous_store());
    let rx = svc.subscribe_changed();
    let src = svc
        .add_source("ics_file", "/tmp/cal.ics", None, "Cal")
        .unwrap();
    let r1 = rx.try_recv().expect("a registration notifies");
    svc.add_source("ics_file", "/tmp/cal.ics", None, "Cal")
        .unwrap();
    assert!(
        rx.try_recv().is_err(),
        "a duplicate registration persisted nothing, so it notifies nothing"
    );
    assert!(
        svc.update_source("src-nope", "ics_file", "/tmp/x.ics", None, "X")
            .is_err()
    );
    assert!(rx.try_recv().is_err(), "refusals notify nothing");
    svc.update_source(&src.id, "ics_file", "/tmp/cal.ics", None, "Renamed")
        .unwrap();
    let r2 = rx.try_recv().expect("an edit notifies");
    assert!(r2 > r1);
    svc.remove_source(&src.id).unwrap();
    let r3 = rx.try_recv().expect("a removal notifies");
    assert!(r3 > r2);
    assert!(rx.try_recv().is_err(), "exactly three signals, no more");
}

#[test]
fn confirm_resolves_its_project_before_claiming() {
    let svc = service_with("prefix-confirm", &ambiguous_store());
    let rx = svc.subscribe_changed();
    let src = svc
        .add_source("ics_file", "/tmp/cal.ics", None, "Cal")
        .unwrap();
    assert!(rx.try_recv().is_ok(), "the registration notifies");
    let item = |uid: &str| timetrack_core::ExternalItem {
        uid: uid.into(),
        kind: timetrack_core::ExternalKind::Event,
        title: format!("Event {uid}"),
        started_at: 1_000,
        ended_at: 61_000,
        recurring: false,
    };
    let sg = {
        let g = lock(&svc.inner);
        g.store
            .upsert_suggestions(&src.id, &[item("ev1"), item("ev2")], 1_000)
            .unwrap();
        let pending = g.store.suggestions(true).unwrap();
        assert_eq!(pending.len(), 2);
        pending.into_iter().map(|s| s.id).collect::<Vec<_>>()
    };
    // An ambiguous override refuses with the suggestion still pending:
    // no claim, no entry, no notification.
    assert_eq!(
        svc.confirm_suggestion(&sg[0], Some("aaaaaaaa"))
            .unwrap_err(),
        ServiceError::Rule(RuleError::AmbiguousProject("aaaaaaaa".into()))
    );
    assert_eq!(svc.suggestions().unwrap().len(), 2);
    assert_eq!(svc.snapshot().entries.len(), 3);
    assert!(rx.try_recv().is_err(), "the refusal notifies nothing");
    // ...while a unique prefix confirms onto the resolved project.
    let e = svc.confirm_suggestion(&sg[0], Some("cccccccc")).unwrap();
    assert_eq!(e.project_id, "cccccccc-0000-4000-8000-000000000001");
    assert_eq!(e.source, protocol::EntrySource::External);
    assert_eq!(svc.suggestions().unwrap().len(), 1);
}

// --- source credentials (#149) ---

use crate::credentials::FakeCredentialStore;

fn service_with_fake(name: &str) -> (EntryService, PathBuf, Arc<FakeCredentialStore>) {
    let dir = std::env::temp_dir().join(format!("tt-svc-cred-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("store.json");
    let fake = Arc::new(FakeCredentialStore::new());
    let svc = EntryService::new_with_credentials(store_at(path.clone()), fake.clone()).unwrap();
    (svc, path, fake)
}

/// Every byte SQLite holds for this store: the database plus its
/// WAL, so a secret smuggled into any page or frame is caught.
fn sqlite_bytes(json_path: &std::path::Path) -> Vec<u8> {
    let db_path = SqliteStore::db_path_for(json_path);
    let mut bytes = std::fs::read(&db_path).unwrap_or_default();
    bytes.extend(std::fs::read(db_path.with_extension("db-wal")).unwrap_or_default());
    bytes
}

#[test]
fn credential_set_and_remove_keep_the_secret_out_of_sqlite() {
    let (svc, path, fake) = service_with_fake("round-trip");
    let src = svc
        .add_source("caldav", "https://cal.test/u/", None, "Cal")
        .unwrap();
    assert!(!src.has_credential);

    let secret = "s3cr3t-per-source";
    let set = svc.set_source_credential(&src.id, "alice", secret).unwrap();
    assert!(set.has_credential);
    assert_eq!(set.username.as_deref(), Some("alice"));
    // The secret reached the credential store and only there.
    let reference = crate::credentials::credential_ref(&src.id);
    assert_eq!(fake.get(&reference).unwrap().as_deref(), Some(secret));
    let stored = lock(&svc.inner).store.source(&src.id).unwrap().unwrap();
    assert_eq!(stored.cred_ref.as_deref(), Some(reference.as_str()));
    assert_eq!(stored.cred_username.as_deref(), Some("alice"));
    for field in [
        stored.id.as_str(),
        stored.kind.as_str(),
        stored.locator.as_str(),
        stored.label.as_str(),
        stored.cred_ref.as_deref().unwrap_or_default(),
        stored.cred_username.as_deref().unwrap_or_default(),
    ] {
        assert!(
            !field.contains(secret),
            "no SQLite field may hold the secret: {field:?}"
        );
    }
    let bytes = sqlite_bytes(&path);
    assert!(
        !bytes.windows(secret.len()).any(|w| w == secret.as_bytes()),
        "the secret must not appear in any SQLite byte"
    );

    // Removing clears both the entry and the reference.
    let removed = svc.remove_source_credential(&src.id).unwrap();
    assert!(!removed.has_credential);
    assert_eq!(fake.get(&reference).unwrap(), None);
    let cleared = lock(&svc.inner).store.source(&src.id).unwrap().unwrap();
    assert_eq!(cleared.cred_ref, None);
    // Removing what was never set is a no-op, not an error.
    svc.remove_source_credential(&src.id).unwrap();
}

#[test]
fn credential_changes_notify_but_a_noop_removal_does_not() {
    let (svc, _, _) = service_with_fake("cred-notify");
    let src = svc
        .add_source("caldav", "https://cal.test/u/", None, "Cal")
        .unwrap();
    let rx = svc.subscribe_changed();
    svc.set_source_credential(&src.id, "alice", "s3cr3t")
        .unwrap();
    let r1 = rx.try_recv().expect("storing notifies");
    svc.remove_source_credential(&src.id).unwrap();
    let r2 = rx.try_recv().expect("clearing notifies");
    assert!(r2 > r1);
    svc.remove_source_credential(&src.id).unwrap();
    assert!(
        rx.try_recv().is_err(),
        "removing what was never set persisted nothing"
    );
}

#[test]
fn credential_set_refuses_without_writing_anything() {
    let (svc, _, fake) = service_with_fake("refusals");
    assert!(
        svc.set_source_credential("src-nope", "alice", "s3cr3t")
            .is_err(),
        "an unknown source refuses"
    );
    let src = svc
        .add_source("caldav", "https://cal.test/u/", None, "Cal")
        .unwrap();
    assert!(
        svc.set_source_credential(&src.id, "alice", "").is_err(),
        "an empty secret refuses"
    );
    // No username anywhere: the locator names none and none was given.
    assert!(
        svc.set_source_credential(&src.id, "", "s3cr3t").is_err(),
        "a missing username refuses"
    );
    // ...while a locator userinfo fills the gap.
    let with_user = svc
        .add_source("caldav", "https://bob@cal.test/u/", None, "Cal2")
        .unwrap();
    let set = svc
        .set_source_credential(&with_user.id, "", "s3cr3t")
        .unwrap();
    assert_eq!(set.username.as_deref(), Some("bob"));

    // A down store refuses with the database untouched: no dangling
    // reference, no half-written secret.
    fake.fail_with("daemon away");
    assert!(
        svc.set_source_credential(&src.id, "alice", "s3cr3t")
            .is_err()
    );
    let stored = lock(&svc.inner).store.source(&src.id).unwrap().unwrap();
    assert_eq!(stored.cred_ref, None);
    fake.heal();
    assert!(svc.remove_source_credential("src-nope").is_err());
}

#[test]
fn credential_remove_keeps_the_reference_when_the_store_is_down() {
    let (svc, _, fake) = service_with_fake("remove-down");
    let src = svc
        .add_source("caldav", "https://cal.test/u/", None, "Cal")
        .unwrap();
    svc.set_source_credential(&src.id, "alice", "s3cr3t")
        .unwrap();
    fake.fail_with("daemon away");
    // The delete failed, so the reference stays: clearing it would
    // silently downgrade the source to the env-var fallback.
    assert!(svc.remove_source_credential(&src.id).is_err());
    let stored = lock(&svc.inner).store.source(&src.id).unwrap().unwrap();
    assert!(stored.cred_ref.is_some());
    fake.heal();
    svc.remove_source_credential(&src.id).unwrap();
}

#[test]
fn remove_source_purges_the_credential_and_its_suggestions() {
    let (svc, _, fake) = service_with_fake("remove");
    let src = svc
        .add_source("caldav", "https://cal.test/u/", None, "Cal")
        .unwrap();
    svc.set_source_credential(&src.id, "alice", "s3cr3t")
        .unwrap();
    let reference = crate::credentials::credential_ref(&src.id);
    let item = |uid: &str| timetrack_core::ExternalItem {
        uid: uid.into(),
        kind: timetrack_core::ExternalKind::Event,
        title: format!("Event {uid}"),
        started_at: 1_000,
        ended_at: 61_000,
        recurring: false,
    };
    {
        let g = lock(&svc.inner);
        g.store
            .upsert_suggestions(&src.id, &[item("ev1"), item("ev2"), item("ev3")], 1_000)
            .unwrap();
    }
    // One decided each way before the removal: a confirmed entry
    // and a dismissal, beside the still-pending third.
    let pending = svc.suggestions().unwrap();
    assert_eq!(pending.len(), 3);
    let confirmed = svc.confirm_suggestion(&pending[0].id, None).unwrap();
    svc.dismiss_suggestion(&pending[1].id).unwrap();
    svc.remove_source(&src.id).unwrap();
    assert_eq!(fake.get(&reference).unwrap(), None, "the secret is purged");
    assert!(lock(&svc.inner).store.source(&src.id).unwrap().is_none());
    assert!(svc.suggestions().unwrap().is_empty());
    let decided = lock(&svc.inner).store.suggestions(false).unwrap();
    assert_eq!(decided.len(), 2, "decided rows survive the removal");
    assert!(
        svc.snapshot().entries.iter().any(|e| e.id == confirmed.id),
        "the confirmed entry is tracked time now, not a suggestion"
    );
    assert!(svc.remove_source(&src.id).is_err(), "twice refuses");

    // A down store does not hold deletion hostage: the row (the
    // app's only reference) still goes, orphaning at most an
    // unreachable entry.
    let src = svc
        .add_source("caldav", "https://cal.test/u2/", None, "Cal2")
        .unwrap();
    svc.set_source_credential(&src.id, "alice", "s3cr3t")
        .unwrap();
    fake.fail_with("daemon away");
    svc.remove_source(&src.id).unwrap();
    assert!(lock(&svc.inner).store.source(&src.id).unwrap().is_none());
}

#[test]
fn refresh_authenticates_with_the_stored_per_source_credential() {
    use crate::caldav::fake::{Answer, multistatus, spawn};

    // Basic alice:s3cr3t-per-source, lowercased like the header
    // text it is matched against: only the stored secret is
    // accepted — no TIMETRACK_CALDAV_PASSWORD is involved.
    const BASIC: &str = "authorization: basic ywxpy2u6cznjcjn0lxblci1zb3vyy2u=";
    // The incremental shape: a CTag probe, an ETag listing, one GET.
    let (base, server) = spawn(3, |method, path, headers| {
        if !headers.to_ascii_lowercase().contains(BASIC) {
            return Answer::status_body("401 Unauthorized", "login first");
        }
        if method == "PROPFIND" && path == "/cal/" {
            if headers.to_ascii_lowercase().contains("depth: 0") {
                return Answer::status_body(
                    "207 Multi-Status",
                    &multistatus(
                        "<d:response><d:href>/cal/</d:href>\
                         <d:propstat><d:prop>\
                         <cs:getctag xmlns:cs=\"http://calendarserver.org/ns/\">ctag-1</cs:getctag>\
                         </d:prop>\
                         <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>",
                    ),
                );
            }
            return Answer::status_body(
                "207 Multi-Status",
                &multistatus(
                    "<d:response><d:href>/cal/a.ics</d:href>\
                     <d:propstat><d:prop><d:getetag>\"v1\"</d:getetag></d:prop>\
                     <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>",
                ),
            );
        }
        if method == "GET" && path == "/cal/a.ics" {
            let now = now_ms();
            let basic = |ms: i64| {
                timetrack_core::format_local_iso8601(ms, &timetrack_core::Tz::utc())
                    .replace(['-', ':'], "")
            };
            return Answer {
                status: "200 OK".to_string(),
                headers: vec![("ETag".to_string(), "\"v1\"".to_string())],
                body: format!(
                    "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:ev-per-source\r\nSUMMARY:Per-source auth\r\nDTSTART:{}Z\r\nDTEND:{}Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
                    basic(now - 1_800_000),
                    basic(now + 1_800_000),
                ),
            };
        }
        Answer::status_body("404 Not Found", "no such path")
    });

    let (svc, _, _) = service_with_fake("refresh-auth");
    let src = svc
        .add_source("caldav", &format!("{base}/cal/"), None, "Cal")
        .unwrap();
    // The locator names no user, so the stored username is the one
    // the server sees.
    svc.set_source_credential(&src.id, "alice", "s3cr3t-per-source")
        .unwrap();
    let tally = svc.refresh_source(Some(&src.id)).unwrap();
    assert_eq!((tally.fetched, tally.inserted), (1, 1));
    let log = server.join().unwrap();
    assert_eq!(log.len(), 3, "probe, listing, and one download");
    assert!(
        log.iter().all(|e| e.to_ascii_lowercase().contains(BASIC)),
        "every request authenticated"
    );
    let pending = svc.suggestions().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].title, "Per-source auth");
}

#[test]
fn refresh_with_a_dangling_reference_errors_actionably() {
    let (svc, _, fake) = service_with_fake("refresh-dangling");
    let src = svc
        .add_source("caldav", "https://cal.test/u/", None, "Cal")
        .unwrap();
    svc.set_source_credential(&src.id, "alice", "s3cr3t")
        .unwrap();
    // The OS entry vanishes out of band (another manager deleted
    // it): the refresh must say how to fix it, not silently fall
    // back to the environment.
    fake.delete(&crate::credentials::credential_ref(&src.id))
        .unwrap();
    let err = svc.refresh_source(Some(&src.id)).unwrap_err();
    assert!(
        err.to_string().contains("source-set-credential"),
        "the error says how to fix it: {err}"
    );
}

#[test]
fn refresh_is_incremental_and_reconciles_remote_changes() {
    use crate::caldav::fake::{Answer, multistatus, spawn};
    use std::sync::{Arc, Mutex};

    // Server state the test mutates between refreshes.
    struct Resource {
        etag: &'static str,
        body: String,
    }
    struct Server {
        ctag: &'static str,
        resources: Vec<(&'static str, Resource)>,
    }
    let basic = |ms: i64| {
        timetrack_core::format_local_iso8601(ms, &timetrack_core::Tz::utc()).replace(['-', ':'], "")
    };
    let now = now_ms();
    let event = |uid: &str, summary: &str, start: i64, end: i64| {
        format!(
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nSUMMARY:{summary}\r\nDTSTART:{}Z\r\nDTEND:{}Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
            basic(start),
            basic(end)
        )
    };
    let state = Arc::new(Mutex::new(Server {
        ctag: "ctag-1",
        resources: vec![
            (
                "a.ics",
                Resource {
                    etag: "\"a1\"",
                    body: event("ev-a", "Alpha", now - 3_600_000, now - 1_800_000),
                },
            ),
            (
                "b.ics",
                Resource {
                    etag: "\"b1\"",
                    body: event("ev-b", "Beta", now + 1_800_000, now + 3_600_000),
                },
            ),
            (
                "c.ics",
                Resource {
                    etag: "\"c1\"",
                    body: event("ev-c", "Gamma", now + 5_400_000, now + 7_200_000),
                },
            ),
        ],
    }));
    let route_state = state.clone();
    // r1: probe + listing + 3 GETs; r2: probe alone; r3: probe +
    // listing + GET b; r4: probe + listing. Eleven requests, 4 GETs.
    let (base, server) = spawn(11, move |method, path, headers| {
        let state = route_state.lock().unwrap();
        if method == "PROPFIND" && path == "/cal/" {
            if headers.to_ascii_lowercase().contains("depth: 0") {
                return Answer::status_body(
                    "207 Multi-Status",
                    &multistatus(&format!(
                        "<d:response><d:href>/cal/</d:href>\
                         <d:propstat><d:prop>\
                         <cs:getctag xmlns:cs=\"http://calendarserver.org/ns/\">\
                         {}</cs:getctag></d:prop>\
                         <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>",
                        state.ctag
                    )),
                );
            }
            let mut inner = String::from(
                "<d:response><d:href>/cal/</d:href>\
                 <d:propstat><d:prop><d:displayname>Cal</d:displayname></d:prop>\
                 <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>",
            );
            for (name, resource) in &state.resources {
                inner.push_str(&format!(
                    "<d:response><d:href>/cal/{name}</d:href>\
                     <d:propstat><d:prop><d:getetag>{}</d:getetag></d:prop>\
                     <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>",
                    resource.etag
                ));
            }
            return Answer::status_body("207 Multi-Status", &multistatus(&inner));
        }
        if let Some(name) = path.strip_prefix("/cal/")
            && let Some((_, resource)) = state.resources.iter().find(|(n, _)| *n == name)
        {
            return Answer {
                status: "200 OK".to_string(),
                headers: vec![("ETag".to_string(), resource.etag.to_string())],
                body: resource.body.clone(),
            };
        }
        Answer::status_body("404 Not Found", "no such path")
    });

    let (svc, _, _) = service_with_fake("refresh-incr");
    let src = svc
        .add_source("caldav", &format!("{base}/cal/"), None, "Cal")
        .unwrap();

    // r1: the full first fetch inserts three suggestions.
    let tally = svc.refresh_source(Some(&src.id)).unwrap();
    assert_eq!((tally.fetched, tally.inserted), (3, 3));
    assert_eq!(svc.suggestions().unwrap().len(), 3);

    // r2: nothing changed — the probe is the whole refresh.
    let tally = svc.refresh_source(Some(&src.id)).unwrap();
    assert_eq!(
        (
            tally.fetched,
            tally.inserted,
            tally.updated,
            tally.withdrawn
        ),
        (0, 0, 0, 0)
    );

    // r3: b is retitled remotely — its pending suggestion updates
    // in place instead of duplicating.
    {
        let mut state = state.lock().unwrap();
        state.ctag = "ctag-2";
        let b = state
            .resources
            .iter_mut()
            .find(|(n, _)| *n == "b.ics")
            .unwrap();
        b.1.etag = "\"b2\"";
        b.1.body = event("ev-b", "Beta rescheduled", now + 1_800_000, now + 3_600_000);
    }
    let tally = svc.refresh_source(Some(&src.id)).unwrap();
    assert_eq!((tally.fetched, tally.inserted, tally.updated), (1, 0, 1));
    let pending = svc.suggestions().unwrap();
    assert_eq!(pending.len(), 3);
    assert!(
        pending
            .iter()
            .any(|s| s.external_uid == "ev-b" && s.title == "Beta rescheduled"),
        "the retitle lands on the pending suggestion: {pending:?}"
    );

    // Decide two: a confirms into a real entry, b dismisses. Then
    // the server deletes a and c.
    let a_id = pending
        .iter()
        .find(|s| s.external_uid == "ev-a")
        .unwrap()
        .id
        .clone();
    let b_id = pending
        .iter()
        .find(|s| s.external_uid == "ev-b")
        .unwrap()
        .id
        .clone();
    svc.confirm_suggestion(&a_id, None).unwrap();
    svc.dismiss_suggestion(&b_id).unwrap();
    {
        let mut state = state.lock().unwrap();
        state.ctag = "ctag-3";
        state.resources.retain(|(n, _)| *n == "b.ics");
    }
    let tally = svc.refresh_source(Some(&src.id)).unwrap();
    assert_eq!(
        tally.withdrawn, 1,
        "only the still-pending deletion withdraws"
    );
    // The confirmed entry survives with its decision row; the
    // dismissal survives; the withdrawn pending row is gone.
    assert_eq!(svc.snapshot().entries.len(), 1);
    assert_eq!(svc.snapshot().entries[0].description, "Alpha");
    let all = lock(&svc.inner).store.suggestions(false).unwrap();
    assert_eq!(all.len(), 2);
    assert!(
        all.iter()
            .any(|s| s.external_uid == "ev-a" && s.status == "confirmed"),
        "the confirmed row survives its resource: {all:?}"
    );
    assert!(
        all.iter()
            .any(|s| s.external_uid == "ev-b" && s.status == "dismissed"),
        "the dismissal survives anything: {all:?}"
    );
    assert!(svc.suggestions().unwrap().is_empty());

    let log = server.join().unwrap();
    assert_eq!(log.len(), 11);
    assert_eq!(
        log.iter().filter(|e| e.starts_with("GET ")).count(),
        4,
        "three first-fetch downloads and one changed download: {log:?}"
    );
    assert!(
        log.iter().all(|e| {
            let line = e.lines().next().unwrap_or("");
            line.starts_with("PROPFIND ") || line.starts_with("GET ")
        }),
        "refresh sent only reads"
    );
}

#[test]
fn refresh_recovers_from_a_dead_sync_token() {
    use crate::caldav::fake::{Answer, multistatus, spawn};
    use std::sync::{Arc, Mutex};

    let basic = |ms: i64| {
        timetrack_core::format_local_iso8601(ms, &timetrack_core::Tz::utc()).replace(['-', ':'], "")
    };
    let now = now_ms();
    struct Server {
        phase: u8,
        body: String,
    }
    // Phase 0 speaks sync-collection; in phase 1 the token died
    // and sync is gone, so the refresh must PROPFIND a full resync
    // instead of losing anything.
    let state = Arc::new(Mutex::new(Server {
        phase: 0,
        body: format!(
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:ev-tok\r\nSUMMARY:Token\r\nDTSTART:{}Z\r\nDTEND:{}Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
            basic(now - 1_800_000),
            basic(now + 1_800_000),
        ),
    }));
    let route_state = state.clone();
    // r1: probe + REPORT + GET. r2: REPORT (410) + probe + listing
    // + GET.
    let (base, server) = spawn(7, move |method, path, headers| {
        let state = route_state.lock().unwrap();
        if method == "REPORT" && path == "/cal/" {
            if state.phase == 0 {
                return Answer::status_body(
                    "207 Multi-Status",
                    &multistatus(
                        "<d:response><d:href>/cal/a.ics</d:href>\
                         <d:propstat><d:prop><d:getetag>\"t1\"</d:getetag></d:prop>\
                         <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>\
                         <d:sync-token>tok-1</d:sync-token>",
                    ),
                );
            }
            return Answer::status_body("410 Gone", "unknown token");
        }
        if method == "PROPFIND" && path == "/cal/" {
            if headers.to_ascii_lowercase().contains("depth: 0") {
                let reports = if state.phase == 0 {
                    "<d:supported-report-set><d:supported-report><d:report>\
                     <d:sync-collection/></d:report></d:supported-report>\
                     </d:supported-report-set>"
                } else {
                    ""
                };
                return Answer::status_body(
                    "207 Multi-Status",
                    &multistatus(&format!(
                        "<d:response><d:href>/cal/</d:href><d:propstat><d:prop>\
                         <cs:getctag xmlns:cs=\"http://calendarserver.org/ns/\">\
                         ctag-{}</cs:getctag>{}</d:prop>\
                         <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>",
                        state.phase + 1,
                        reports
                    )),
                );
            }
            // The phase-1 listing: the same body, a rotated ETag.
            return Answer::status_body(
                "207 Multi-Status",
                &multistatus(
                    "<d:response><d:href>/cal/a.ics</d:href>\
                     <d:propstat><d:prop><d:getetag>\"t2\"</d:getetag></d:prop>\
                     <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>",
                ),
            );
        }
        if method == "GET" && path == "/cal/a.ics" {
            let etag = if state.phase == 0 { "\"t1\"" } else { "\"t2\"" };
            return Answer {
                status: "200 OK".to_string(),
                headers: vec![("ETag".to_string(), etag.to_string())],
                body: state.body.clone(),
            };
        }
        Answer::status_body("404 Not Found", "no such path")
    });

    let (svc, _, _) = service_with_fake("refresh-token");
    let src = svc
        .add_source("caldav", &format!("{base}/cal/"), None, "Cal")
        .unwrap();
    let tally = svc.refresh_source(Some(&src.id)).unwrap();
    assert_eq!((tally.fetched, tally.inserted), (1, 1));
    {
        let g = lock(&svc.inner);
        let stored = g.store.caldav_sync_state(&src.id).unwrap().unwrap();
        assert_eq!(stored.sync_token.as_deref(), Some("tok-1"));
    }
    state.lock().unwrap().phase = 1;
    // The resync replays the same event: no duplicate, no loss —
    // and the dead token is replaced by the fresh CTag.
    let tally = svc.refresh_source(Some(&src.id)).unwrap();
    assert_eq!((tally.fetched, tally.inserted, tally.withdrawn), (0, 0, 0));
    assert_eq!(svc.suggestions().unwrap().len(), 1);
    {
        let g = lock(&svc.inner);
        let stored = g.store.caldav_sync_state(&src.id).unwrap().unwrap();
        assert_eq!(stored.sync_token, None);
        assert_eq!(stored.ctag.as_deref(), Some("ctag-2"));
        let resources = g.store.caldav_resources(&src.id).unwrap();
        assert_eq!(resources.len(), 1);
        assert_eq!(resources[0].etag.as_deref(), Some("\"t2\""));
    }
    let log = server.join().unwrap();
    assert_eq!(log.len(), 7);
    assert!(
        log[3].starts_with("REPORT /cal/") && log[3].contains("tok-1"),
        "the second refresh leads with the stored token: {}",
        log[3]
    );
    assert!(
        log.iter().all(|e| {
            let line = e.lines().next().unwrap_or("");
            line.starts_with("PROPFIND ") || line.starts_with("GET ") || line.starts_with("REPORT ")
        }),
        "refresh sent only reads"
    );
}

// --- CalDAV discovery (#150) ---

#[test]
fn discovery_lends_a_source_stored_credential() {
    use crate::caldav::fake::{Answer, multistatus, spawn};

    // Basic alice:s3cr3t-lent, lowercased like the header text it
    // is matched against: only the stored secret is accepted.
    const BASIC: &str = "authorization: basic ywxpy2u6cznjcjn0lwxlbnq=";
    // Two for the anonymous run, three for the authed one.
    let (base, server) = spawn(5, |method, path, headers| {
        if !headers.to_ascii_lowercase().contains(BASIC) {
            return Answer::status_body("401 Unauthorized", "login first");
        }
        if path == "/.well-known/caldav" {
            return Answer::status_body("404 Not Found", "no well-known");
        }
        if method == "PROPFIND" && path == "/dav/" {
            if headers.contains("Depth: 0") {
                return Answer::status_body(
                    "207 Multi-Status",
                    &multistatus(
                        "<d:response><d:href>/dav/</d:href>\
                         <d:propstat><d:prop/>\
                         <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>",
                    ),
                );
            }
            return Answer::status_body(
                "207 Multi-Status",
                &multistatus(
                    "<d:response><d:href>/dav/</d:href>\
                     <d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype>\
                     </d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>\
                     <d:response><d:href>/dav/cal/</d:href>\
                     <d:propstat><d:prop><d:resourcetype><d:collection/><c:calendar/></d:resourcetype>\
                     <d:displayname>Lent</d:displayname>\
                     </d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>",
                ),
            );
        }
        Answer::status_body("404 Not Found", "no such path")
    });

    let (svc, _, _) = service_with_fake("discover-lent");
    // The locator names no user: the stored username is the one
    // the server sees, exactly as in refresh.
    let src = svc
        .add_source("caldav", &format!("{base}/dav/"), None, "Cal")
        .unwrap();
    svc.set_source_credential(&src.id, "alice", "s3cr3t-lent")
        .unwrap();
    // Without the source the fake 401s (no userinfo, no fallback
    // username); with it the stored pair authenticates.
    assert!(
        svc.discover_caldav(&format!("{base}/dav/"), None)
            .unwrap_err()
            .to_string()
            .contains("401")
    );
    let found = svc
        .discover_caldav(&format!("{base}/dav/"), Some(&src.id))
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].display_name, "Lent");
    assert_eq!(found[0].url, format!("{base}/dav/cal/"));
    assert_eq!(found[0].components, ["VEVENT", "VTODO"]);
    // Discovery registers nothing and suggests nothing.
    assert_eq!(svc.sources().unwrap().len(), 1);
    assert!(svc.suggestions().unwrap().is_empty());
    let log = server.join().unwrap();
    assert_eq!(log.len(), 5);
    assert!(
        log.iter().all(|e| {
            let line = e.lines().next().unwrap_or("");
            line.starts_with("PROPFIND ") || line.starts_with("GET ")
        }),
        "discovery sent only reads"
    );
}

#[test]
fn discovery_validates_before_touching_the_network() {
    let (svc, _, _) = service_with_fake("discover-refusals");
    assert!(svc.discover_caldav("", None).is_err(), "empty refuses");
    assert!(
        svc.discover_caldav("https://alice:secret@cal.test/u/", None)
            .unwrap_err()
            .to_string()
            .contains("source-set-credential"),
        "a locator password refuses"
    );
    assert!(
        svc.discover_caldav("http://calendar.example/dav/", None)
            .unwrap_err()
            .to_string()
            .contains("HTTPS"),
        "non-loopback http refuses discovery"
    );
    assert!(
        svc.add_source("caldav", "http://calendar.example/dav/", None, "Plain")
            .unwrap_err()
            .to_string()
            .contains("HTTPS"),
        "non-loopback http refuses registration"
    );
    let loopback = svc
        .add_source("caldav", "http://127.0.0.1:8080/dav/", None, "Local")
        .unwrap();
    assert!(
        svc.update_source(
            &loopback.id,
            "caldav",
            "http://calendar.example/dav/",
            None,
            "Plain"
        )
        .unwrap_err()
        .to_string()
        .contains("HTTPS"),
        "non-loopback http refuses update"
    );
    assert!(
        svc.discover_caldav("https://cal.test/u/", Some("src-nope"))
            .unwrap_err()
            .to_string()
            .contains("src-nope"),
        "an unknown source refuses"
    );
}

#[test]
fn source_id_prefix_resolution_works_and_ambiguous_refuses() {
    let dir = std::env::temp_dir().join("tt-svc-source-prefix");
    let _ = std::fs::remove_dir_all(&dir);
    let db_path = dir.join("store.db");
    {
        let store = SqliteStore::open_file(&db_path).unwrap();
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "INSERT INTO external_sources(id, kind, locator, project_id, label, created_at, updated_at, device_id)
             VALUES ('aaaaaaaa-0000-4000-8000-000000000001', 'caldav', 'https://cal.test/1/', NULL, 'One', 1, 1, 'dev'),
                    ('aaaaaaaa-0000-4000-8000-000000000002', 'caldav', 'https://cal.test/2/', NULL, 'Two', 1, 1, 'dev'),
                    ('cccccccc-0000-4000-8000-000000000001', 'ics_file', '/tmp/no-such-file.ics', NULL, 'Unique', 1, 1, 'dev')",
            [],
        )
        .unwrap();
        drop(store);
    }
    let fake = Arc::new(FakeCredentialStore::new());
    let svc =
        EntryService::new_with_credentials(SqliteStore::open_file(&db_path).unwrap(), fake.clone())
            .unwrap();

    // Ambiguous prefix refuses without mutating anything across all paths.
    for err in [
        svc.update_source("aaaaaaaa", "ics_file", "/tmp/x.ics", None, "X")
            .unwrap_err(),
        svc.set_source_credential("aaaaaaaa", "alice", "s3cr3t")
            .unwrap_err(),
        svc.remove_source_credential("aaaaaaaa").unwrap_err(),
        svc.remove_source("aaaaaaaa").unwrap_err(),
        svc.refresh_source(Some("aaaaaaaa")).unwrap_err(),
        svc.discover_caldav("https://cal.test/", Some("aaaaaaaa"))
            .unwrap_err(),
    ] {
        assert_eq!(
            err,
            ServiceError::Rule(RuleError::AmbiguousSource("aaaaaaaa".into()))
        );
    }
    assert_eq!(svc.sources().unwrap().len(), 3);

    // Unique prefix resolves cleanly on update, credential ops, and remove.
    let updated = svc
        .update_source("cccccccc", "caldav", "https://cal.test/3/", None, "Three")
        .unwrap();
    assert_eq!(updated.id, "cccccccc-0000-4000-8000-000000000001");
    assert_eq!(updated.label, "Three");

    let cred = svc
        .set_source_credential("cccccccc", "alice", "s3cr3t")
        .unwrap();
    assert!(cred.has_credential);
    assert_eq!(
        fake.get("caldav/cccccccc-0000-4000-8000-000000000001")
            .unwrap()
            .as_deref(),
        Some("s3cr3t")
    );
    let cleared = svc.remove_source_credential("cccccccc").unwrap();
    assert!(!cleared.has_credential);

    svc.remove_source("cccccccc").unwrap();
    assert_eq!(svc.sources().unwrap().len(), 2);
    let stones = lock(&svc.inner).store.tombstones().unwrap();
    assert!(
        stones
            .iter()
            .any(|t| { t.id == "cccccccc-0000-4000-8000-000000000001" && t.kind == "source" })
    );
}

// --- Phase 2B: targeted in-place mutations & pre-image rollback ---

#[test]
fn large_store_mutations_stay_consistent_with_snapshot_and_disk() {
    let dir = std::env::temp_dir().join("tt-svc-20k");
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("store.json");
    let project_id = "11111111-1111-4111-8111-111111111111".to_string();
    let now = now_ms();
    let base = now - 30_000 * 60_000;
    let seed = Store {
        version: core::STORE_VERSION,
        projects: vec![timetrack_core::Project {
            id: project_id.clone(),
            name: "Bulk".into(),
            colour: None,
            archived: false,
        }],
        entries: (0..20_000i64)
            .map(|i| timetrack_core::Entry {
                id: format!("00000000-0000-4000-8000-{i:012}"),
                project_id: project_id.clone(),
                description: format!("item-{i}"),
                started_at: base + i * 60_000,
                ended_at: base + (i + 1) * 60_000,
                source: EntrySource::Manual,
                note: None,
            })
            .collect(),
    };
    let store = store_at(path.clone());
    store.save_all(&seed, 1_000).unwrap();

    let svc = EntryService::new(store).unwrap();
    let initial = svc.snapshot();
    let base_total = 20_000i64 * 60_000;
    assert_eq!(initial.all.entry_count, 20_000);
    assert_eq!(initial.total_ms, base_total);
    assert_eq!(initial.all.per_project.get(&project_id), Some(&base_total));

    let qa = svc.quick_add(&project_id, 15 * 60_000).unwrap();
    let after_qa = svc.snapshot();
    assert_eq!(after_qa.all.entry_count, 20_001);
    assert_eq!(after_qa.total_ms, base_total + 15 * 60_000);

    let edited = svc.set_text(&qa.id, "focused work").unwrap();
    assert_eq!(edited.description, "focused work");
    let after_edit = svc.snapshot();
    assert_eq!(after_edit.all.entry_count, 20_001);
    assert_eq!(after_edit.total_ms, base_total + 15 * 60_000);
    assert_eq!(
        after_edit
            .entries
            .iter()
            .find(|e| e.id == qa.id)
            .map(|e| e.description.as_str()),
        Some("focused work")
    );

    let (half_a, half_b) = svc.split(&qa.id, qa.started_at + 5 * 60_000).unwrap();
    assert_eq!(half_a.duration_ms(), 5 * 60_000);
    assert_eq!(half_b.duration_ms(), 10 * 60_000);
    let after_split = svc.snapshot();
    assert_eq!(after_split.all.entry_count, 20_002);
    assert_eq!(after_split.total_ms, base_total + 15 * 60_000);

    let merged = svc.merge(&[half_b.id.clone(), half_a.id.clone()]).unwrap();
    assert_eq!(merged.duration_ms(), 15 * 60_000);
    let after_merge = svc.snapshot();
    assert_eq!(after_merge.all.entry_count, 20_001);
    assert_eq!(after_merge.total_ms, base_total + 15 * 60_000);

    svc.delete_entry(&merged.id).unwrap();
    let after_delete = svc.snapshot();
    assert_eq!(after_delete.all.entry_count, 20_000);
    assert_eq!(after_delete.total_ms, base_total);
    assert_eq!(
        after_delete.all.per_project.get(&project_id),
        Some(&base_total)
    );

    drop(svc);
    let reopened = EntryService::new(store_at(path)).unwrap();
    let reopened_snap = reopened.snapshot();
    assert_eq!(reopened_snap.all.entry_count, 20_000);
    assert_eq!(reopened_snap.total_ms, base_total);
}

#[test]
fn failed_save_rolls_back_all_targeted_mutations() {
    let (svc, path) = service("targeted-rollback");
    let p1 = project(&svc);
    let p2 = svc.add_project("Unused").unwrap();
    let now = now_ms();
    let e1 = svc
        .add(&p1.id, "first", now - 3_600_000, now - 2_400_000)
        .unwrap();
    let e2 = svc
        .add(&p1.id, "second", now - 2_400_000, now - 1_200_000)
        .unwrap();
    let e3 = svc.add(&p1.id, "third", now - 1_200_000, now).unwrap();
    let rx = svc.subscribe_changed();
    let before_data = lock(&svc.inner).data.clone();

    let db_path = SqliteStore::db_path_for(&path);
    let mut locker = rusqlite::Connection::open(&db_path).unwrap();
    let lock_tx = locker.transaction().unwrap();
    lock_tx
        .execute(
            "INSERT INTO meta(key, value) VALUES ('lock_probe', '1')
             ON CONFLICT(key) DO NOTHING",
            [],
        )
        .unwrap();

    let err = svc.set_times(&e1.id, now - 7_200_000, now - 1_800_000);
    assert!(
        matches!(err, Err(ServiceError::Storage(_))),
        "set_times: {err:?}"
    );
    assert_eq!(lock(&svc.inner).data, before_data);

    let err = svc.delete_entry(&e1.id);
    assert!(
        matches!(err, Err(ServiceError::Storage(_))),
        "delete_entry: {err:?}"
    );
    assert_eq!(lock(&svc.inner).data, before_data);

    let err = svc.split(&e3.id, now - 600_000);
    assert!(
        matches!(err, Err(ServiceError::Storage(_))),
        "split: {err:?}"
    );
    assert_eq!(lock(&svc.inner).data, before_data);

    let err = svc.merge(&[e2.id.clone(), e1.id.clone()]);
    assert!(
        matches!(err, Err(ServiceError::Storage(_))),
        "merge reverse: {err:?}"
    );
    assert_eq!(lock(&svc.inner).data, before_data);

    let err = svc.merge(&[e1.id.clone(), e2.id.clone()]);
    assert!(
        matches!(err, Err(ServiceError::Storage(_))),
        "merge forward: {err:?}"
    );
    assert_eq!(lock(&svc.inner).data, before_data);

    let err = svc.update_project(&p1.id, "Renamed", 0x112233);
    assert!(
        matches!(err, Err(ServiceError::Storage(_))),
        "update_project: {err:?}"
    );
    assert_eq!(lock(&svc.inner).data, before_data);

    let err = svc.set_archived(&p1.id, true);
    assert!(
        matches!(err, Err(ServiceError::Storage(_))),
        "set_archived: {err:?}"
    );
    assert_eq!(lock(&svc.inner).data, before_data);

    let err = svc.delete_project(&p2.id);
    assert!(
        matches!(err, Err(ServiceError::Storage(_))),
        "delete_project: {err:?}"
    );
    assert_eq!(lock(&svc.inner).data, before_data);

    assert!(rx.try_recv().is_err(), "failed saves must never notify");

    drop(lock_tx);
    drop(locker);

    let reopened = EntryService::new(store_at(path)).unwrap();
    assert_eq!(lock(&reopened.inner).data, before_data);
}

// --- Phase 3: bounded snapshots, composite workspace state, paged list_entries ---

#[test]
fn bounded_snapshot_caps_20k_past_week_entries_and_fits_small_frame() {
    let dir = std::env::temp_dir().join("tt-svc-20k-bounded");
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("store.json");
    let project_id = "11111111-1111-4111-8111-111111111111".to_string();
    let now = now_ms();
    // Place all 20,000 entries strictly before the current ISO week.
    let base = now - 30 * core::MS_PER_DAY - 20_000 * 60_000;
    let seed = Store {
        version: core::STORE_VERSION,
        projects: vec![timetrack_core::Project {
            id: project_id.clone(),
            name: "Bulk".into(),
            colour: None,
            archived: false,
        }],
        entries: (0..20_000i64)
            .map(|i| timetrack_core::Entry {
                id: format!("00000000-0000-4000-8000-{i:012}"),
                project_id: project_id.clone(),
                description: format!("past-week-item-{i}"),
                started_at: base + i * 60_000,
                ended_at: base + (i + 1) * 60_000,
                source: EntrySource::Manual,
                note: None,
            })
            .collect(),
    };
    let store = store_at(path);
    store.save_all(&seed, 1_000).unwrap();

    let svc = EntryService::new(store).unwrap();
    let snap = svc.snapshot();
    assert!(
        snap.entries.len() <= protocol::DEFAULT_SNAPSHOT_ENTRIES,
        "expected <= {}, got {}",
        protocol::DEFAULT_SNAPSHOT_ENTRIES,
        snap.entries.len()
    );
    assert_eq!(snap.entries.len(), protocol::DEFAULT_SNAPSHOT_ENTRIES);
    assert_eq!(snap.total_entries, 20_000);
    assert_eq!(snap.all.entry_count, 20_000);
    assert!(snap.revision >= 1);

    let mut frame_bytes = Vec::new();
    protocol::socket::write_frame(
        &mut frame_bytes,
        &protocol::socket::Frame::Reply(Ok(protocol::socket::Response::Snapshot(Box::new(snap)))),
    )
    .unwrap();
    assert!(
        frame_bytes.len() <= 256 * 1024,
        "bounded snapshot frame was {} bytes (> 256 KiB)",
        frame_bytes.len()
    );
}

#[test]
fn bounded_snapshot_uses_dst_aware_monday_midnight_across_rome_transitions() {
    let rome = core::Tz::parse("Europe/Rome").unwrap();

    for (tag, anchor_day, prior_week_offset_probe) in [
        // Spring-forward week: Mon 2026-03-23 00:00 CET (+01:00) .. Sun 2026-03-29 CEST (+02:00).
        // Sunday 2026-03-22 23:30 CET is 30 min before Monday 00:00 CET, yet a naive calculation
        // using Sunday's +02:00 offset would treat it as Monday 00:30 and wrongly include it.
        ("spring", "2026-03-29", -30 * 60_000i64),
        // Fall-back week: Mon 2026-10-19 00:00 CEST (+02:00) .. Sun 2026-10-25 CET (+01:00).
        // Monday 2026-10-19 00:30 CEST is 30 min after Monday 00:00 CEST, yet a naive calculation
        // using Sunday's +01:00 offset would treat it as Sunday 23:30 and wrongly exclude it.
        ("autumn", "2026-10-25", -30 * 60_000i64),
    ] {
        let dir = std::env::temp_dir().join(format!("tt-svc-dst-bounded-{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("store.json");
        let now = core::parse_anchor_day(anchor_day, "anchor", &rome).unwrap();
        let today = rome.day_of(now);
        let week_start_day = core::iso_week_of(today).start_day;
        let week_start_ms = rome.day_start(week_start_day);

        let project_id = "11111111-1111-4111-8111-111111111111".to_string();
        let mut entries = Vec::new();
        // 50 entries in the prior week, ending with a boundary entry before Monday 00:00 local.
        for i in 0..49i64 {
            let start = week_start_ms - (50 - i) * 3_600_000;
            entries.push(timetrack_core::Entry {
                id: format!("00000000-0000-4000-8000-0000000000{i:02}"),
                project_id: project_id.clone(),
                description: format!("prior-{i}"),
                started_at: start,
                ended_at: start + 60_000,
                source: EntrySource::Manual,
                note: None,
            });
        }
        let just_before_monday = timetrack_core::Entry {
            id: "00000000-0000-4000-8000-100000000001".into(),
            project_id: project_id.clone(),
            description: "just-before-monday".into(),
            started_at: week_start_ms + prior_week_offset_probe,
            ended_at: week_start_ms + prior_week_offset_probe + 60_000,
            source: EntrySource::Manual,
            note: None,
        };
        entries.push(just_before_monday.clone());

        // 250 (> DEFAULT_SNAPSHOT_ENTRIES = 200) entries in this week, starting right at Monday 00:00 local.
        let at_monday_start = timetrack_core::Entry {
            id: "00000000-0000-4000-8000-200000000000".into(),
            project_id: project_id.clone(),
            description: "at-monday-0000".into(),
            started_at: week_start_ms,
            ended_at: week_start_ms + 60_000,
            source: EntrySource::Manual,
            note: None,
        };
        entries.push(at_monday_start.clone());
        let at_monday_0030 = timetrack_core::Entry {
            id: "00000000-0000-4000-8000-200000000001".into(),
            project_id: project_id.clone(),
            description: "at-monday-0030".into(),
            started_at: week_start_ms + 30 * 60_000,
            ended_at: week_start_ms + 31 * 60_000,
            source: EntrySource::Manual,
            note: None,
        };
        entries.push(at_monday_0030.clone());
        for i in 2..250i64 {
            let start = week_start_ms + i * 60_000;
            entries.push(timetrack_core::Entry {
                id: format!("00000000-0000-4000-8000-20000000{i:04}"),
                project_id: project_id.clone(),
                description: format!("this-week-{i}"),
                started_at: start,
                ended_at: start + 30_000,
                source: EntrySource::Manual,
                note: None,
            });
        }

        let store = store_at(path);
        store
            .save_all(
                &Store {
                    version: core::STORE_VERSION,
                    projects: vec![timetrack_core::Project {
                        id: project_id,
                        name: "Rome".into(),
                        colour: None,
                        archived: false,
                    }],
                    entries,
                },
                now,
            )
            .unwrap();

        let svc = EntryService::new_with_tz_and_clock(store, rome.clone(), Arc::new(move || now))
            .unwrap();
        let snap = svc.snapshot();
        assert_eq!(snap.total_entries, 300, "{tag}");
        assert_eq!(
            snap.entries.len(),
            250,
            "{tag}: every entry from Monday 00:00 local must be kept even past 200"
        );
        assert!(
            snap.entries.iter().any(|e| e.id == at_monday_start.id),
            "{tag}: entry at Monday 00:00 local must be included"
        );
        assert!(
            snap.entries.iter().any(|e| e.id == at_monday_0030.id),
            "{tag}: entry at Monday 00:30 local must be included"
        );
        assert!(
            !snap.entries.iter().any(|e| e.id == just_before_monday.id),
            "{tag}: entry before Monday 00:00 local must be excluded once cap is reached"
        );
    }
}

#[test]
fn workspace_state_unchanged_until_mutation_and_list_entries_filters_and_pages() {
    let (svc, _) = service("ws-and-list");
    let p1 = project(&svc);
    let p2 = svc.add_project("Needle Project").unwrap();

    let ws1 = svc
        .workspace_state(None, None)
        .unwrap()
        .expect("since=None returns full state");
    let rev1 = ws1.snapshot.revision;
    assert!(ws1.sync_status.is_some());
    assert_eq!(
        svc.workspace_state(Some(rev1), None).unwrap(),
        None,
        "matching revision returns None (Unchanged)"
    );

    let now = now_ms();
    svc.add(&p1.id, "alpha NEEDLE task", now - 40_000, now - 30_000)
        .unwrap();
    svc.add(&p1.id, "unrelated task", now - 30_000, now - 20_000)
        .unwrap();
    svc.add(&p2.id, "via project name", now - 20_000, now - 10_000)
        .unwrap();
    let e4 = svc.add(&p1.id, "via note", now - 10_000, now).unwrap();
    svc.set_note(&e4.id, Some("hidden NeEdLe note")).unwrap();

    let ws2 = svc
        .workspace_state(Some(rev1), None)
        .unwrap()
        .expect("mutation bumps revision");
    assert!(ws2.snapshot.revision > rev1);
    assert_eq!(ws2.snapshot.total_entries, 4);
    assert_eq!(
        svc.workspace_state(Some(ws2.snapshot.revision), None)
            .unwrap(),
        None
    );

    // Unfiltered paging (newest first).
    let all_page = svc.list_entries(None, 1, 2);
    assert_eq!(all_page.total, 4);
    assert_eq!(all_page.entries.len(), 2);
    assert_eq!(all_page.entries[0].description, "via project name");
    assert_eq!(all_page.entries[1].description, "unrelated task");

    // Filtered paging across description, project name, and sanitized note.
    let needle_page_1 = svc.list_entries(Some("needle"), 0, 2);
    assert_eq!(needle_page_1.total, 3);
    assert_eq!(needle_page_1.entries.len(), 2);
    assert_eq!(needle_page_1.entries[0].description, "via note");
    assert_eq!(needle_page_1.entries[1].description, "via project name");

    let needle_page_2 = svc.list_entries(Some("NEEDLE"), 2, 2);
    assert_eq!(needle_page_2.total, 3);
    assert_eq!(needle_page_2.entries.len(), 1);
    assert_eq!(needle_page_2.entries[0].description, "alpha NEEDLE task");
}
