/* gui/app/tests.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Unit tests for view state, prompt routing, confirmation actions, and exports.

use super::dialogs::ActiveModal;
use super::dialogs::delete::DeleteConfirm;
use super::dialogs::delete_project::DeleteProjectConfirm;
use super::dialogs::entry::EntryDialog;
use super::dialogs::merge::MergeConfirm;
use super::dialogs::project::ProjectPrompt;
use super::dialogs::recolour::RecolourPrompt;
use super::dialogs::source::{CredentialSave, SourceDialog, SourceRemoveConfirm};
use super::dialogs::split::SplitPrompt;
use super::dialogs::sync::{SyncCodeDialog, SyncDialog, SyncMode, SyncUnpairConfirm};
use super::outcomes::{
    delete_action, delete_project_action, merge_action, pending_outcome, remove_source_action,
};
use super::service::{Action, ExportCall, export_range_request, export_request};
use super::state::{EntryFilter, display_tz, newest_quick_add, show_connecting, snapshot_tz};
use super::status::StatusKind;
use super::testsupport::*;
use timetrack_core::QUICK_ADD_MS;
use timetrack_proto::{EntrySource, Snapshot};

#[test]
fn quick_add_buckets_are_5_15_30_60() {
    let mins: Vec<i64> = QUICK_ADD_MS.iter().map(|m| m / 60_000).collect();
    assert_eq!(mins, [5, 15, 30, 60]);
}

#[test]
fn no_running_state_survives_anywhere() {
    // A regression guard: the stopwatch's running entry must not creep
    // back in, because there is no such thing any more (REQUIREMENTS §7).
    // Verify a populated snapshot's serialized JSON carries no `running`
    // key anywhere and every entry has a concrete `ended_at: i64`.
    let snap = Snapshot {
        projects: vec![project("p1", "Work")],
        entries: vec![entry("e1", EntrySource::Manual, 1_000)],
        total_entries: 1,
        ..Default::default()
    };
    assert!(!snap.entries.is_empty());
    let _: i64 = snap.entries[0].ended_at;

    let serialized = serde_json::to_value(&snap).expect("snapshot serializes");
    assert!(
        serialized.get("running").is_none(),
        "snapshot JSON must not carry a `running` key: {serialized}"
    );
    let entry_obj = serialized["entries"][0]
        .as_object()
        .expect("serialized entry is a JSON object");
    assert!(
        !entry_obj.contains_key("running"),
        "entry JSON must not carry a `running` key: {entry_obj:?}"
    );
}

#[test]
fn undo_targets_the_newest_quick_add() {
    let snap = Snapshot {
        entries: vec![
            entry("e3", EntrySource::QuickAdd, 2_000),
            entry("e2", EntrySource::Manual, 1_000),
            entry("e1", EntrySource::QuickAdd, 0),
        ],
        ..Default::default()
    };
    assert_eq!(newest_quick_add(&snap).as_deref(), Some("e3"));
}

#[test]
fn there_is_nothing_to_undo_without_a_quick_add() {
    let snap = Snapshot {
        entries: vec![entry("e1", EntrySource::Manual, 0)],
        ..Default::default()
    };
    assert_eq!(newest_quick_add(&snap), None);
}

#[test]
fn undo_still_targets_the_newest_quick_add_under_an_active_filter() {
    use super::render::home::filtered_entry_indices;
    let mut hidden_quick = entry("e3", EntrySource::QuickAdd, 2_000);
    hidden_quick.description = "groceries".into();
    let mut shown = entry("e2", EntrySource::Manual, 1_000);
    shown.description = "Review PR".into();
    let mut older_quick = entry("e1", EntrySource::QuickAdd, 0);
    older_quick.description = "groceries".into();
    let snap = Snapshot {
        entries: vec![hidden_quick, shown, older_quick],
        projects: vec![project("p1", "Work")],
        ..Default::default()
    };
    let filter = EntryFilter {
        query: "review".into(),
        editing: false,
    };
    assert!(filter.is_active());
    assert_eq!(filtered_entry_indices(&snap, &filter.query), vec![1]);
    assert_eq!(
        newest_quick_add(&snap).as_deref(),
        Some("e3"),
        "undo reads the unfiltered snapshot, never the visible rows"
    );
    assert!(filtered_entry_indices(&snap, "absent").is_empty());
    assert_eq!(newest_quick_add(&snap).as_deref(), Some("e3"));
}

#[test]
fn only_connection_notices_are_cleared_by_a_snapshot() {
    assert!(is_connection_notice_check(StatusKind::NoService));
    assert!(is_connection_notice_check(StatusKind::VersionMismatch));
    assert!(!is_connection_notice_check(StatusKind::Service));
    assert!(!is_connection_notice_check(StatusKind::Local));
}

fn is_connection_notice_check(kind: StatusKind) -> bool {
    super::status::is_connection_notice(kind)
}

#[test]
fn active_modal_variants_have_distinct_kinds_and_consistent_text_routing() {
    let modals = vec![
        ActiveModal::Entry(EntryDialog::new("p1".into(), "Work".into())),
        ActiveModal::Project(ProjectPrompt {
            edit_id: None,
            name: "Work".into(),
            caret: Default::default(),
            error: None,
        }),
        ActiveModal::Split(SplitPrompt {
            entry_id: "e1".into(),
            started_at: 0,
            ended_at: 60_000,
            at: "-10".into(),
            caret: Default::default(),
            error: None,
        }),
        ActiveModal::Source(SourceDialog::new(vec![])),
        ActiveModal::Sync(SyncDialog::new(SyncMode::Create)),
        ActiveModal::Merge(MergeConfirm {
            ids: vec!["e1".into()],
            summary: String::new(),
        }),
        ActiveModal::Delete(DeleteConfirm {
            id: "e1".into(),
            summary: String::new(),
        }),
        ActiveModal::Recolour(RecolourPrompt::new("p1".into(), "Work".into(), None)),
        ActiveModal::DeleteProject(DeleteProjectConfirm {
            id: "p1".into(),
            summary: String::new(),
        }),
        ActiveModal::SourceRemove(SourceRemoveConfirm {
            id: "s1".into(),
            summary: String::new(),
        }),
        ActiveModal::SyncCode(SyncCodeDialog {
            code: "CODE".into(),
            rotated: false,
            copied: false,
        }),
        ActiveModal::SyncUnpair(SyncUnpairConfirm {
            summary: String::new(),
        }),
    ];
    let mut kinds: Vec<&'static str> = modals.iter().map(ActiveModal::kind).collect();
    kinds.sort_unstable();
    kinds.dedup();
    assert_eq!(kinds.len(), 12);
}

#[test]
fn the_entries_filter_clears_query_and_editing_together() {
    let mut filter = EntryFilter {
        query: "review".into(),
        editing: true,
    };
    assert!(filter.is_active());
    filter.clear();
    assert!(!filter.is_active());
    assert!(!filter.editing);
    assert!(!EntryFilter::default().is_active());
}

#[test]
fn connecting_shows_until_the_first_snapshot_or_status() {
    assert!(show_connecting(false, None));
    assert!(!show_connecting(true, None));
    assert!(!show_connecting(false, Some(StatusKind::NoService)));
    assert!(!show_connecting(false, Some(StatusKind::Local)));
    assert!(!show_connecting(true, Some(StatusKind::Local)));
}

#[test]
fn confirm_actions_carry_exactly_the_confirmed_ids() {
    let merge = MergeConfirm {
        ids: vec!["e1".into(), "e2".into()],
        summary: String::new(),
    };
    match merge_action(&merge) {
        Action::MergeEntries { ids } => assert_eq!(ids, ["e1", "e2"]),
        other => panic!("expected MergeEntries, got {other:?}"),
    }
    let delete = DeleteConfirm {
        id: "e9".into(),
        summary: String::new(),
    };
    match delete_action(&delete) {
        Action::DeleteEntry(id) => assert_eq!(id, "e9"),
        other => panic!("expected DeleteEntry, got {other:?}"),
    }
    let delete_project = DeleteProjectConfirm {
        id: "p9".into(),
        summary: String::new(),
    };
    match delete_project_action(&delete_project) {
        Action::DeleteProject(id) => assert_eq!(id, "p9"),
        other => panic!("expected DeleteProject, got {other:?}"),
    }
}

#[test]
fn success_labels_name_the_project_not_its_id() {
    let snap = merge_snapshot();
    assert_eq!(
        pending_outcome(
            &Action::QuickAdd {
                project: "p1".into(),
                ms: 3_600_000
            },
            &snap,
            &[]
        ),
        Some(Some("added 1h to Work".to_string()))
    );
    assert_eq!(
        pending_outcome(&Action::StartService, &snap, &[]),
        Some(None)
    );
    assert_eq!(pending_outcome(&Action::Refresh, &snap, &[]), None);
    assert_eq!(pending_outcome(&Action::LoadMoreEntries, &snap, &[]), None);
    assert_eq!(
        pending_outcome(
            &Action::ExportCsv(ExportCall::Scoped(export_request(
                timetrack_core::ExportScope::All,
                0,
                0,
                &utc_tz()
            ))),
            &snap,
            &[]
        ),
        None
    );
    assert_eq!(
        pending_outcome(
            &Action::InstallUpdate {
                url: "https://example.invalid/x".into(),
                version: "9.9".into()
            },
            &snap,
            &[]
        ),
        None
    );
}

#[test]
fn source_outcomes_name_the_label_not_the_id() {
    let snap = merge_snapshot();
    let sources = vec![source_view("src-1", "Cal")];
    assert_eq!(
        pending_outcome(
            &Action::AddSource {
                kind: "ics_file".into(),
                locator: "/tmp/cal.ics".into(),
                project_id: None,
                label: "Cal".into(),
                credential: CredentialSave::Keep,
            },
            &snap,
            &sources
        ),
        Some(Some("created source Cal".to_string()))
    );
    assert_eq!(
        pending_outcome(
            &Action::AddSource {
                kind: "ics_file".into(),
                locator: "/tmp/other.ics".into(),
                project_id: None,
                label: String::new(),
                credential: CredentialSave::Keep,
            },
            &snap,
            &sources
        ),
        Some(Some("created source other.ics".to_string())),
        "an empty label derives like the service does"
    );
    assert_eq!(
        pending_outcome(
            &Action::UpdateSource {
                id: "src-1".into(),
                kind: "ics_file".into(),
                locator: "/tmp/cal.ics".into(),
                project_id: None,
                label: "Cal".into(),
                credential: CredentialSave::Keep,
            },
            &snap,
            &sources
        ),
        Some(Some("updated source Cal".to_string()))
    );
    assert_eq!(
        pending_outcome(&Action::RemoveSource("src-1".into()), &snap, &sources),
        Some(Some("removed source Cal".to_string()))
    );
    assert_eq!(
        pending_outcome(&Action::RemoveSource("src-gone".into()), &snap, &sources),
        Some(Some("removed source src-gone".to_string())),
        "an unknown source falls back to its id"
    );
    assert_eq!(
        pending_outcome(&Action::RefreshSources { id: None }, &snap, &sources),
        Some(Some("calendars refreshed".to_string())),
        "the all-sources refresh keeps its sentence"
    );
    assert_eq!(
        pending_outcome(
            &Action::RefreshSources {
                id: Some("src-1".into()),
            },
            &snap,
            &sources
        ),
        Some(Some("source refreshed".to_string()))
    );
    let remove = SourceRemoveConfirm {
        id: "src-1".into(),
        summary: String::new(),
    };
    match remove_source_action(&remove) {
        Action::RemoveSource(id) => assert_eq!(id, "src-1"),
        other => panic!("expected RemoveSource, got {other:?}"),
    }
    assert_eq!(
        pending_outcome(&Action::PickSyncFolder, &snap, &sources),
        None
    );
    assert_eq!(
        pending_outcome(&Action::SyncShowCode, &snap, &sources),
        Some(None)
    );
    assert_eq!(
        pending_outcome(
            &Action::SyncEnable {
                folder: "/tmp/sync".into(),
                pairing_code: None,
            },
            &snap,
            &sources
        ),
        Some(Some("folder sync enabled for /tmp/sync".to_string()))
    );
    assert_eq!(
        pending_outcome(&Action::SyncNow, &snap, &sources),
        Some(Some("sync completed".to_string()))
    );
    assert_eq!(
        pending_outcome(&Action::SyncRepair, &snap, &sources),
        Some(Some("sync repaired".to_string()))
    );
    assert_eq!(
        pending_outcome(&Action::SyncUnpair { delete_file: false }, &snap, &sources),
        Some(Some("sync unpaired".to_string()))
    );
    assert_eq!(
        pending_outcome(&Action::SyncUnpair { delete_file: true }, &snap, &sources),
        Some(Some("sync unpaired and device file deleted".to_string()))
    );
    assert_eq!(
        pending_outcome(&Action::SyncRotateKey, &snap, &sources),
        Some(Some("sync key rotated — re-pair other devices".to_string()))
    );
    assert_eq!(
        pending_outcome(&Action::SyncRestoreConflict("c1".into()), &snap, &sources),
        Some(Some("conflict restored — sync to propagate".to_string()))
    );
}

#[test]
fn the_snapshot_zone_is_strict_for_parsing_and_placeholder_for_drawing() {
    let mut snap = Snapshot::default();
    assert_eq!(
        snapshot_tz(&snap),
        Err(timetrack_core::TzError::MissingSnapshotZone)
    );
    assert_eq!(display_tz(&snap), timetrack_core::Tz::utc());
    snap.tz = "Europe/Rome".into();
    assert_eq!(snapshot_tz(&snap).unwrap().name(), "Europe/Rome");
    assert_eq!(display_tz(&snap).name(), "Europe/Rome");
}

#[test]
fn an_export_request_names_one_period_everywhere() {
    let scope = timetrack_core::ExportScope::Week;
    let anchor = day_anchor("2026-10-08");
    let now = day_anchor("2026-11-05");
    let request = export_request(scope, anchor, now, &utc_tz());
    assert_eq!(request.period_id, "2026-W41");
    assert_eq!(request.suggested_name, "timetrack-export-week-2026-W41.csv");
    assert!(
        request.path.ends_with("timetrack-export-week-2026-W41.csv"),
        "the fallback path names the same week: {}",
        request.path
    );
    assert_eq!(
        request.anchor_ms,
        Some(anchor),
        "a chosen period uses the anchored call"
    );
}

#[test]
fn an_export_request_for_all_time_ignores_the_anchor() {
    let anchor = day_anchor("2026-10-08");
    let request = export_request(timetrack_core::ExportScope::All, anchor, anchor, &utc_tz());
    assert_eq!(request.period_id, "all time");
    assert_eq!(request.suggested_name, "timetrack-export-all.csv");
    assert_eq!(request.anchor_ms, None, "all time uses the old call");
}

#[test]
fn a_range_request_names_both_days_everywhere() {
    let from = day_anchor("2026-10-01");
    let to = day_anchor("2026-10-15");
    let request = export_range_request(from, to, &utc_tz());
    assert_eq!(request.from_ms, from);
    assert_eq!(request.to_ms, to);
    assert_eq!(request.period_id, "2026-10-01..2026-10-15");
    assert_eq!(
        request.suggested_name,
        "timetrack-export-range-2026-10-01..2026-10-15.csv"
    );
    assert!(
        request
            .path
            .ends_with("timetrack-export-range-2026-10-01..2026-10-15.csv"),
        "the fallback path names the same range: {}",
        request.path
    );
    let snap = merge_snapshot();
    assert_eq!(
        pending_outcome(&Action::ExportCsv(ExportCall::Range(request)), &snap, &[]),
        None
    );
}

#[test]
fn an_export_issued_under_an_active_filter_holds_the_full_scoped_rows() {
    use super::render::home::filtered_entry_indices;
    let mut snap = preview_snapshot();
    snap.projects = vec![project("p1", "Work")];
    snap.entries[0].description = "groceries".into();
    snap.entries[1].description = "Review PR".into();
    snap.entries[2].description = "groceries".into();
    let filter = EntryFilter {
        query: "review".into(),
        editing: false,
    };
    assert!(filter.is_active());
    assert_eq!(filtered_entry_indices(&snap, &filter.query), vec![1]);

    let anchor = day_anchor("2026-10-08");
    assert_eq!(
        preview_ids(&snap, timetrack_core::ExportScope::Week, anchor),
        vec!["e2".to_string(), "e3".to_string()]
    );
    assert_eq!(
        preview_ids(&snap, timetrack_core::ExportScope::All, anchor),
        vec!["e1".to_string(), "e2".to_string(), "e3".to_string()]
    );
    assert_eq!(
        preview_range_ids(&snap, day_anchor("2026-10-01"), day_anchor("2026-10-15")),
        vec!["e2".to_string(), "e3".to_string()],
        "the range export preview is unfiltered too"
    );
    assert!(filtered_entry_indices(&snap, "absent").is_empty());
    assert_eq!(
        preview_ids(&snap, timetrack_core::ExportScope::Week, anchor),
        vec!["e2".to_string(), "e3".to_string()]
    );

    let now = day_anchor("2026-11-05");
    let request = export_request(timetrack_core::ExportScope::Week, anchor, now, &utc_tz());
    assert_eq!(request.scope, timetrack_core::ExportScope::Week);
    assert_eq!(request.anchor_ms, Some(anchor));
    assert_eq!(request.period_id, "2026-W41");
}

#[test]
fn cycle_index_wraps_both_directions_and_handles_empty() {
    use super::state::cycle_index;
    assert_eq!(cycle_index(0, 0, 1), 0);
    assert_eq!(cycle_index(0, 0, -1), 0);
    assert_eq!(cycle_index(0, 1, 1), 0);
    assert_eq!(cycle_index(0, 1, -1), 0);
    assert_eq!(cycle_index(0, 3, 1), 1);
    assert_eq!(cycle_index(2, 3, 1), 0);
    assert_eq!(cycle_index(0, 3, -1), 2);
}
