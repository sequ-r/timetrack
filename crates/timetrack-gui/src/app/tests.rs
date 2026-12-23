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
    delete_action, delete_project_action, merge_action, pending_outcome, refresh_summary,
    remove_source_action,
};
use super::service::{Action, ExportCall, export_range_request, export_request};
use super::state::{EntryFilter, display_tz, newest_quick_add, show_connecting, snapshot_tz};
use super::status::StatusKind;
use super::testsupport::*;
use timetrack_core::QUICK_ADD_MS;
use timetrack_proto::{EntrySource, ProjectView, Snapshot};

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
        projects: vec![
            project("p1", "Work"),
            ProjectView {
                id: "p2".into(),
                name: "Home".into(),
                colour: Some(0x2ea043),
                archived: true,
            },
        ],
        entries: vec![
            entry("e1", EntrySource::Manual, 1_000),
            entry("e2", EntrySource::QuickAdd, 2_000),
            entry("e3", EntrySource::External, 3_000),
        ],
        total_entries: 3,
        ..Default::default()
    };
    let serialized = serde_json::to_value(&snap).expect("snapshot serializes");
    fn find_key(value: &serde_json::Value, key: &str) -> Vec<String> {
        match value {
            serde_json::Value::Object(map) => {
                let mut found: Vec<String> = map
                    .iter()
                    .filter(|(k, _)| k.as_str() == key)
                    .map(|(k, _)| k.clone())
                    .collect();
                for child in map.values() {
                    found.extend(find_key(child, key));
                }
                found
            }
            serde_json::Value::Array(items) => {
                items.iter().flat_map(|item| find_key(item, key)).collect()
            }
            _ => Vec::new(),
        }
    }
    let running = find_key(&serialized, "running");
    assert!(
        running.is_empty(),
        "snapshot JSON must carry no `running` key anywhere: {running:?} in {serialized}"
    );
    let entries = serialized["entries"]
        .as_array()
        .expect("serialized entries are an array");
    assert_eq!(entries.len(), 3);
    for entry_obj in entries {
        let obj = entry_obj
            .as_object()
            .expect("serialized entry is an object");
        assert!(
            !obj.contains_key("running"),
            "entry JSON must not carry a `running` key: {obj:?}"
        );
        assert!(
            obj.get("ended_at").and_then(|v| v.as_i64()).is_some(),
            "every serialized entry must carry a concrete i64 ended_at: {obj:?}"
        );
    }
    let projects = serialized["projects"]
        .as_array()
        .expect("serialized projects are an array");
    assert_eq!(projects.len(), 2);
    for project_obj in projects {
        let obj = project_obj
            .as_object()
            .expect("serialized project is an object");
        assert!(
            !obj.contains_key("running"),
            "project JSON must not carry a `running` key: {obj:?}"
        );
    }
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
        (
            ActiveModal::Entry(EntryDialog::new("p1".into(), "Work".into())),
            "Entry",
            Some("type to edit · tab next field · enter save · esc cancel"),
        ),
        (
            ActiveModal::Project(ProjectPrompt {
                edit_id: None,
                name: "Work".into(),
                caret: Default::default(),
                error: None,
            }),
            "Project",
            Some("type a name · enter save · esc cancel"),
        ),
        (
            ActiveModal::Split(SplitPrompt {
                entry_id: "e1".into(),
                started_at: 0,
                ended_at: 60_000,
                at: "-10".into(),
                caret: Default::default(),
                error: None,
            }),
            "Split",
            Some("type a moment · enter split · esc cancel"),
        ),
        (
            ActiveModal::Source(SourceDialog::new(vec![])),
            "Source",
            Some(
                "type to edit · tab next field · h/l cycle kind and project · enter save · esc cancel",
            ),
        ),
        (
            ActiveModal::Sync(SyncDialog::new(SyncMode::Create)),
            "Sync",
            Some(
                "type to edit · tab next field · h/l switch mode · enter enable sync · esc cancel",
            ),
        ),
        (
            ActiveModal::Merge(MergeConfirm {
                ids: vec!["e1".into(), "e2".into()],
                summary: String::new(),
            }),
            "Merge",
            Some("m to confirm the merge · esc to cancel"),
        ),
        (
            ActiveModal::Delete(DeleteConfirm {
                id: "e1".into(),
                summary: String::new(),
            }),
            "Delete",
            Some("d to confirm the delete · esc to cancel"),
        ),
        (
            ActiveModal::Recolour(RecolourPrompt::new("p1".into(), "Work".into(), None)),
            "Recolour",
            None,
        ),
        (
            ActiveModal::DeleteProject(DeleteProjectConfirm {
                id: "p1".into(),
                summary: String::new(),
            }),
            "DeleteProject",
            None,
        ),
        (
            ActiveModal::SourceRemove(SourceRemoveConfirm {
                id: "s1".into(),
                summary: String::new(),
            }),
            "SourceRemove",
            Some("Confirm to remove the source · esc to cancel"),
        ),
        (
            ActiveModal::SyncCode(SyncCodeDialog {
                code: "CODE".into(),
                rotated: false,
                copied: false,
            }),
            "SyncCode",
            Some("copy or note this pairing code · esc close"),
        ),
        (
            ActiveModal::SyncUnpair(SyncUnpairConfirm {
                summary: String::new(),
            }),
            "SyncUnpair",
            Some("choose whether to delete this device's sync file · esc to cancel"),
        ),
    ];

    let mut kinds: Vec<&'static str> = modals.iter().map(|(m, _, _)| m.kind()).collect();
    for (modal, expected_kind, expected_hint) in &modals {
        assert_eq!(modal.kind(), *expected_kind);
        assert_eq!(
            modal.footer_hint(),
            *expected_hint,
            "hint for {expected_kind}"
        );
    }
    // Text-bearing dialogs route their focused field; confirmation-only
    // modals must not claim a text field exists.
    for (modal, kind, _) in &modals {
        let has_text = routes_text(kind);
        assert_eq!(
            modal.focused_text().is_some(),
            has_text,
            "focused text routing for {kind}"
        );
        let mut clone = modal.clone();
        assert_eq!(
            clone.focused_text_mut().is_some(),
            has_text,
            "mutable focused text routing for {kind}"
        );
    }
    kinds.sort_unstable();
    let expected = [
        "Delete",
        "DeleteProject",
        "Entry",
        "Merge",
        "Project",
        "Recolour",
        "Source",
        "SourceRemove",
        "Split",
        "Sync",
        "SyncCode",
        "SyncUnpair",
    ];
    assert_eq!(kinds, expected);
}

fn routes_text(kind: &str) -> bool {
    matches!(kind, "Entry" | "Project" | "Split" | "Source" | "Sync")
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
        Some(None),
        "refresh reserves a slot; its label comes from the RefreshView summary"
    );
    assert_eq!(
        pending_outcome(
            &Action::RefreshSources {
                id: Some("src-1".into()),
            },
            &snap,
            &sources
        ),
        Some(None)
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
fn refresh_summary_reports_counts_and_sanitized_skip_reasons() {
    let clean = timetrack_proto::RefreshView {
        fetched: 5,
        inserted: 3,
        skipped: 0,
        updated: 1,
        withdrawn: 0,
        skip_reasons: Vec::new(),
    };
    assert_eq!(
        refresh_summary(&clean),
        "refreshed: 3 new suggestions, 1 updated"
    );
    let singular = timetrack_proto::RefreshView {
        inserted: 1,
        updated: 0,
        withdrawn: 2,
        ..clean.clone()
    };
    assert_eq!(
        refresh_summary(&singular),
        "refreshed: 1 new suggestion, 2 withdrawn"
    );
    let idle = timetrack_proto::RefreshView {
        fetched: 0,
        inserted: 0,
        updated: 0,
        ..clean.clone()
    };
    assert_eq!(refresh_summary(&idle), "refreshed: 0 new suggestions");

    let with_skips = timetrack_proto::RefreshView {
        fetched: 2,
        inserted: 2,
        skipped: 3,
        updated: 0,
        withdrawn: 1,
        skip_reasons: vec![
            "Meeting A: unsupported recurrence rule part BYWEEKNO".into(),
            "Orphan: missing UID".into(),
            "Holiday: all-day item is not suggested".into(),
        ],
    };
    assert_eq!(
        refresh_summary(&with_skips),
        "refreshed: 2 new suggestions, 1 withdrawn, 3 skipped (Meeting A: unsupported recurrence rule part BYWEEKNO; Orphan: missing UID; Holiday: all-day item is not suggested)"
    );

    // More skipped than the three shown: notes how many more were skipped.
    let many = timetrack_proto::RefreshView {
        skipped: 25,
        skip_reasons: (0..20).map(|i| format!("Item {i}: missing UID")).collect(),
        ..with_skips.clone()
    };
    assert_eq!(
        refresh_summary(&many),
        "refreshed: 2 new suggestions, 1 withdrawn, 25 skipped (Item 0: missing UID; Item 1: missing UID; Item 2: missing UID; and 22 more)"
    );

    // Untrusted reasons from an older/newer peer: control chars, newlines,
    // ANSI escapes and overlong text are all neutralized and bounded.
    let long = "B".repeat(200);
    let hostile = timetrack_proto::RefreshView {
        fetched: 0,
        inserted: 0,
        skipped: 2,
        updated: 0,
        withdrawn: 0,
        skip_reasons: vec![
            "Bad\nTitle\u{1b}[31m: bad\trule\u{7}".to_string(),
            format!("{long}: too long"),
            "\u{1b}".to_string(), // sanitizes to whitespace only -> dropped
        ],
    };
    let shown = refresh_summary(&hostile);
    assert!(
        !shown.chars().any(char::is_control),
        "control char in {shown:?}"
    );
    assert!(!shown.contains("  "), "uncollapsed space in {shown:?}");
    assert!(shown.contains("(Bad Title [31m: bad rule; "), "{shown}");
    assert!(
        shown.ends_with(&format!("{}…)", "B".repeat(100))),
        "bounded reason: {shown}"
    );
    assert!(
        !shown.contains(&"B".repeat(101)),
        "reason over 100 chars: {shown}"
    );

    // An older service sends no skip_reasons: tally still reads cleanly.
    let older = timetrack_proto::RefreshView {
        skipped: 4,
        updated: 0,
        skip_reasons: Vec::new(),
        ..clean
    };
    assert_eq!(
        refresh_summary(&older),
        "refreshed: 3 new suggestions, 4 skipped"
    );

    // Glossary guard: suggestion, never row/interval/draft entry.
    for line in [refresh_summary(&clean), refresh_summary(&with_skips)] {
        for banned in [" row", "interval", "draft entry", "report"] {
            assert!(!line.contains(banned), "{banned} in {line}");
        }
    }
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
