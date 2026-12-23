/* gui/app/export/tests.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Unit tests for export preview pagination, caching, scope resets and CSV
//! preview parity (#223), plus the scoped/range preview ordering pins.

use super::ExportState;
use super::picker::RangeEnd;
use super::preview::{
    PREVIEW_PAGE_SIZE, clamp_preview_page, preview_page_count, preview_page_key_delta,
    preview_page_ordinals, preview_page_slice, preview_position_label,
};
use crate::app::testsupport::{
    day_anchor, preview_ids, preview_range_ids, preview_snapshot, store_from_snapshot, utc_tz,
};
use timetrack_core::{ExportScope, export_csv_at, export_csv_between};

/// Values `1..=count` standing in for oldest-first entries, so slice
/// contents read directly as 1-based entry ordinals.
fn numbered(count: usize) -> Vec<usize> {
    (1..=count).collect()
}

/// A store of `count` hour-long entries spaced two hours apart from
/// `start_ms`, in insertion order (the service exports them oldest first).
fn spaced_store(count: usize, start_ms: i64) -> timetrack_core::Store {
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let started_at = start_ms + (i as i64) * 2 * 3_600_000;
        entries.push(timetrack_core::Entry {
            id: format!("e{:03}", i + 1),
            project_id: "p1".into(),
            description: format!("entry {:03}", i + 1),
            started_at,
            ended_at: started_at + 3_600_000,
            source: timetrack_core::EntrySource::Manual,
            note: None,
        });
    }
    timetrack_core::Store {
        version: timetrack_core::STORE_VERSION,
        projects: vec![timetrack_core::Project {
            id: "p1".into(),
            name: "Work".into(),
            colour: Some(0x2ea043),
            archived: false,
        }],
        entries,
    }
}

fn load_preview(state: &mut ExportState, csv: String) {
    let req = state.start_preview_request(true);
    assert!(state.apply_preview_result(req, Ok(csv)));
}

#[test]
fn preview_empty_scope_has_zero_pages_and_safe_empty_slice() {
    assert_eq!(preview_page_count(0), 0);
    assert_eq!(clamp_preview_page(0, 0), 0);
    assert_eq!(clamp_preview_page(99, 0), 0);
    assert_eq!(clamp_preview_page(usize::MAX, 0), 0);
    assert!(preview_page_slice(&[] as &[u32], 0).is_empty());
    assert!(preview_page_slice(&[] as &[u32], usize::MAX).is_empty());
    assert_eq!(preview_page_ordinals(0, 0), None);
    assert_eq!(preview_page_ordinals(0, 99), None);
    assert_eq!(preview_position_label(0, 0), "No entries in this scope");
    assert_eq!(preview_position_label(0, 99), "No entries in this scope");

    let mut state = ExportState::new(day_anchor("2026-10-05"));
    state.page_preview_by(-1);
    assert_eq!(state.preview_page, 0);
    state.page_preview_by(1);
    assert_eq!(state.preview_page, 0);
    state.set_preview_page(usize::MAX);
    assert_eq!(state.preview_page, 0);
}

#[test]
fn preview_exactly_twenty_entries_is_a_single_disabled_ends_page() {
    let entries = numbered(20);
    assert_eq!(PREVIEW_PAGE_SIZE, 20);
    assert_eq!(preview_page_count(20), 1);
    assert_eq!(preview_page_slice(&entries, 0), entries.as_slice());
    assert_eq!(clamp_preview_page(1, 20), 0);
    assert_eq!(clamp_preview_page(40, 20), 0);
    assert_eq!(preview_page_ordinals(20, 0), Some((1, 20)));
    assert_eq!(preview_position_label(20, 0), "entries 1–20 of 20");

    let mut state = ExportState::new(day_anchor("2026-10-05"));
    state.preview_entries = entries
        .iter()
        .map(|n| timetrack_core::ExportPreviewItem {
            id: format!("e{n}"),
            project: "Work".into(),
            description: format!("entry {n}"),
            duration: "01:00:00".into(),
        })
        .collect();
    state.page_preview_by(1);
    assert_eq!(
        state.preview_page, 0,
        "Next on the only page stays on page 0 (disabled/clamped)"
    );
    state.page_preview_by(-1);
    assert_eq!(
        state.preview_page, 0,
        "Previous on the first page stays on page 0"
    );
}

#[test]
fn preview_twenty_one_entries_pages_first_twenty_then_last_one() {
    let entries = numbered(21);
    assert_eq!(preview_page_count(21), 2);
    assert_eq!(
        preview_page_slice(&entries, 0),
        (1..=20).collect::<Vec<_>>()
    );
    assert_eq!(preview_page_slice(&entries, 1), vec![21]);
    assert_eq!(preview_page_ordinals(21, 0), Some((1, 20)));
    assert_eq!(preview_page_ordinals(21, 1), Some((21, 21)));
    assert_eq!(preview_position_label(21, 1), "entries 21–21 of 21");

    let mut state = ExportState::new(day_anchor("2026-10-05"));
    state.preview_entries = entries
        .iter()
        .map(|n| timetrack_core::ExportPreviewItem {
            id: format!("e{n}"),
            project: "Work".into(),
            description: format!("entry {n}"),
            duration: "01:00:00".into(),
        })
        .collect();
    state.page_preview_by(1);
    assert_eq!(state.preview_page, 1);
    state.page_preview_by(1);
    assert_eq!(
        state.preview_page, 1,
        "Next from the last page clamps to the last page"
    );
    state.set_preview_page(99);
    assert_eq!(state.preview_page, 1);
    state.page_preview_by(-1);
    assert_eq!(state.preview_page, 0);
    state.page_preview_by(-1);
    assert_eq!(
        state.preview_page, 0,
        "Previous from page 0 stays on page 0"
    );
}

#[test]
fn preview_large_scope_last_page_and_ordinals_match_issue_example() {
    let entries = numbered(213);
    assert_eq!(preview_page_count(213), 11);
    assert_eq!(
        preview_page_slice(&entries, 1),
        (21..=40).collect::<Vec<_>>(),
        "page index 1 holds entries 21..=40"
    );
    assert_eq!(preview_position_label(213, 1), "entries 21–40 of 213");

    let last = preview_page_slice(&entries, 10);
    assert_eq!(last.len(), 13);
    assert_eq!(last, (201..=213).collect::<Vec<_>>());
    assert_eq!(preview_page_ordinals(213, 10), Some((201, 213)));
    assert_eq!(preview_position_label(213, 10), "entries 201–213 of 213");
    // Out-of-range pages clamp to the last valid page (index 10), never past it.
    assert_eq!(preview_page_slice(&entries, 40), last);
    assert_eq!(preview_page_ordinals(213, 40), Some((201, 213)));
}

#[test]
fn preview_out_of_range_page_indices_clamp_cleanly() {
    let three = numbered(3);
    assert_eq!(preview_page_count(3), 1);
    assert_eq!(preview_page_slice(&three, 40), three.as_slice());
    assert_eq!(clamp_preview_page(40, 3), 0);
    assert_eq!(preview_page_ordinals(3, 40), Some((1, 3)));

    let mut state = ExportState::new(day_anchor("2026-10-05"));
    state.preview_entries = (0..45)
        .map(|n| timetrack_core::ExportPreviewItem {
            id: format!("e{n}"),
            project: "Work".into(),
            description: format!("entry {n}"),
            duration: "01:00:00".into(),
        })
        .collect();
    state.set_preview_page(99);
    assert_eq!(
        state.preview_page, 2,
        "page 99 of 45 entries clamps to page 2"
    );
    assert_eq!(
        preview_page_slice(&state.preview_entries, state.preview_page).len(),
        5
    );
    // A shrinking list always clamps the stored page on data arrival.
    state.set_preview_page(2);
    let csv = export_csv_at(
        &spaced_store(3, day_anchor("2026-10-05")),
        ExportScope::Week,
        day_anchor("2026-10-05"),
        &utc_tz(),
    );
    let req = state.start_preview_request(false);
    assert!(state.apply_preview_result(req, Ok(csv)));
    assert_eq!(
        state.preview_page, 0,
        "shrinking 45 entries to 3 while on page 2 clamps to page 0"
    );
    assert_eq!(state.current_preview_page(), 0);
}

#[test]
fn preview_scope_anchor_and_range_changes_reset_page_to_zero() {
    let tz = utc_tz();
    let anchor = day_anchor("2026-10-08");
    let mut state = ExportState::new(anchor);
    let week_csv = export_csv_at(
        &spaced_store(45, day_anchor("2026-10-05")),
        ExportScope::Week,
        anchor,
        &tz,
    );
    load_preview(&mut state, week_csv);
    assert_eq!(state.preview_entries.len(), 45);
    state.set_preview_page(2);
    assert_eq!(state.preview_page, 2);

    // Week -> Month export scope change resets to page 0.
    state.picker.set_scope(ExportScope::Month, &tz);
    assert_eq!(state.picker.scope, ExportScope::Month);
    state.start_preview_request(true);
    assert_eq!(state.preview_page, 0);
    let month_csv = export_csv_at(
        &spaced_store(45, day_anchor("2026-10-05")),
        ExportScope::Month,
        anchor,
        &tz,
    );
    assert!(state.apply_preview_result(state.preview_request_id, Ok(month_csv.clone())));
    state.set_preview_page(1);
    assert_eq!(state.preview_page, 1);

    // Month -> All scope change resets to page 0.
    state.picker.set_scope(ExportScope::All, &tz);
    assert_eq!(state.picker.scope, ExportScope::All);
    state.start_preview_request(true);
    assert_eq!(state.preview_page, 0);

    // Anchor stepper changes reset to page 0.
    state.picker.set_scope(ExportScope::Week, &tz);
    state.set_preview_page(2);
    let before_step = state.picker.anchor_ms;
    state.picker.step(1, &tz);
    assert_ne!(state.picker.anchor_ms, before_step);
    state.start_preview_request(true);
    assert_eq!(state.preview_page, 0);

    // Typed anchor commit changes reset to page 0.
    state.preview_page = 2;
    state.picker.start_editing();
    state.picker.anchor_text = "2026-10-01".to_string();
    assert!(state.picker.commit(&tz));
    assert_ne!(state.picker.anchor_ms, before_step);
    state.start_preview_request(true);
    assert_eq!(state.preview_page, 0);

    // Custom range selection resets to page 0.
    state.preview_page = 2;
    state.picker.select_range();
    assert!(state.picker.is_range());
    state.start_preview_request(true);
    assert_eq!(state.preview_page, 0);

    // Committed custom range day changes reset to page 0.
    state.preview_page = 2;
    let before_from = state.picker.range.from_ms;
    state.picker.start_range_editing(RangeEnd::From);
    state.picker.range.from_text = "2026-10-01".to_string();
    assert!(state.picker.range.commit(&tz));
    assert_ne!(state.picker.range.from_ms, before_from);
    state.start_preview_request(true);
    assert_eq!(state.preview_page, 0);

    // Same-selection background data refreshes keep a still-valid page.
    let req = state.start_preview_request(false);
    assert!(state.apply_preview_result(req, Ok(month_csv)));
    assert_eq!(state.preview_page, 0, "page 0 stays on page 0");
    state.preview_page = 1;
    state.preview_entries.clear();
    state.preview_entries = (0..30)
        .map(|n| timetrack_core::ExportPreviewItem {
            id: format!("e{n}"),
            project: "Work".into(),
            description: format!("entry {n}"),
            duration: "01:00:00".into(),
        })
        .collect();
    assert_eq!(state.current_preview_page(), 1);
}

#[test]
fn preview_full_week_csv_pages_reach_entries_41_to_45_and_past_200() {
    // 45 entries inside one ISO week: more than two full pages in one scope.
    let store = spaced_store(45, day_anchor("2026-10-05"));
    let anchor = day_anchor("2026-10-08");
    let week_csv = export_csv_at(&store, ExportScope::Week, anchor, &utc_tz());
    let mut state = ExportState::new(anchor);
    load_preview(&mut state, week_csv.clone());
    assert_eq!(
        state.preview_entries.len(),
        45,
        "nothing truncates the cached preview to 20 before slicing"
    );

    let page0 = preview_page_slice(&state.preview_entries, 0);
    assert_eq!(page0.len(), 20);
    assert_eq!(page0[0].id, "e001");
    assert_eq!(page0[19].id, "e020");
    state.set_preview_page(1);
    let page1 = preview_page_slice(&state.preview_entries, state.current_preview_page());
    assert_eq!(page1.len(), 20);
    assert_eq!(page1[0].id, "e021");
    assert_eq!(page1[19].id, "e040");

    state.page_preview_by(1);
    let last_page = state.current_preview_page();
    let page2 = preview_page_slice(&state.preview_entries, last_page);
    assert_eq!(page2.len(), 5, "entries 41–45 live on the last page");
    assert_eq!(
        page2.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
        vec!["e041", "e042", "e043", "e044", "e045"]
    );
    assert_eq!(preview_position_label(45, last_page), "entries 41–45 of 45");

    // Custom date-range export pages the same way over its whole CSV.
    let range_csv = export_csv_between(
        &store,
        day_anchor("2026-10-05"),
        day_anchor("2026-10-11"),
        &utc_tz(),
    );
    state.picker.select_range();
    load_preview(&mut state, range_csv);
    assert_eq!(state.preview_entries.len(), 45);
    assert_eq!(
        state.preview_page, 0,
        "switching to the range reset the page"
    );
    state.set_preview_page(2);
    assert_eq!(
        preview_page_slice(&state.preview_entries, state.current_preview_page())[0].id,
        "e041"
    );

    // The exported CSV itself is untouched: header + 45 entries + trailing newline.
    assert_eq!(week_csv.lines().count(), 46);
    assert_eq!(
        week_csv.lines().next(),
        Some(timetrack_core::CSV_HEADER),
        "CSV header unchanged"
    );

    // A 250-entry month (more than the 200-entry snapshot window) is paged in
    // full from its CSV: the last page reaches entries 241–250.
    let big = spaced_store(250, day_anchor("2026-10-01"));
    let month_csv = export_csv_at(
        &big,
        ExportScope::Month,
        day_anchor("2026-10-15"),
        &utc_tz(),
    );
    state.picker.set_scope(ExportScope::Month, &utc_tz());
    load_preview(&mut state, month_csv);
    assert_eq!(state.preview_entries.len(), 250);
    assert_eq!(preview_page_count(state.preview_entries.len()), 13);
    state.set_preview_page(12);
    let last = preview_page_slice(&state.preview_entries, state.current_preview_page());
    assert_eq!(last.len(), 10);
    assert_eq!(last[0].id, "e241");
    assert_eq!(last[9].id, "e250");
    assert_eq!(
        preview_position_label(state.preview_entries.len(), state.current_preview_page()),
        "entries 241–250 of 250"
    );
}

#[test]
fn preview_stale_replies_and_fetch_errors_never_corrupt_page_state() {
    let tz = utc_tz();
    let mut state = ExportState::new(day_anchor("2026-10-08"));
    let old_csv = export_csv_at(
        &spaced_store(45, day_anchor("2026-10-05")),
        ExportScope::Week,
        day_anchor("2026-10-08"),
        &tz,
    );
    let old_req = state.start_preview_request(true);
    // Scope changed before the old reply arrived: new request supersedes it.
    state.picker.set_scope(ExportScope::Month, &tz);
    let new_req = state.start_preview_request(true);
    assert!(new_req > old_req);
    assert!(!state.apply_preview_result(old_req, Ok(old_csv)));
    assert!(
        state.preview_entries.is_empty(),
        "a superseded reply never overwrites the newer scope"
    );

    let small_csv = export_csv_at(
        &spaced_store(3, day_anchor("2026-10-01")),
        ExportScope::Month,
        day_anchor("2026-10-08"),
        &tz,
    );
    assert!(state.apply_preview_result(new_req, Ok(small_csv)));
    assert!(!state.preview_loading);
    assert_eq!(state.preview_entries.len(), 3);
    assert_eq!(state.preview_error, None);

    // A later failed fetch for this scope reports inline and keeps page 0.
    let fail_req = state.start_preview_request(true);
    assert!(state.apply_preview_result(fail_req, Err("service unreachable".into())));
    assert_eq!(state.preview_error.as_deref(), Some("service unreachable"));
    assert!(state.preview_entries.is_empty());
    assert_eq!(state.preview_page, 0);

    // A malformed header is handled without panic as an inline error.
    let bad_req = state.start_preview_request(true);
    assert!(state.apply_preview_result(bad_req, Ok("not,a,header\n".to_string())));
    assert!(state.preview_error.is_some());
    assert_eq!(state.preview_page, 0);
}

#[test]
fn preview_paging_keys_never_clash_with_text_fields_or_letters() {
    assert_eq!(
        preview_page_key_delta("left", false, false, false),
        Some(-1)
    );
    assert_eq!(
        preview_page_key_delta("right", false, false, false),
        Some(1)
    );
    for (ctrl, alt, platform) in [
        (true, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        assert_eq!(preview_page_key_delta("left", ctrl, alt, platform), None);
        assert_eq!(preview_page_key_delta("right", ctrl, alt, platform), None);
    }
    for letter in ["n", "p", "j", "k", "a", "e", "t", "[", "]"] {
        assert_eq!(preview_page_key_delta(letter, false, false, false), None);
    }

    // While a day field is open, the picker reports typing and consumes
    // Left/Right itself (caret movement), so on_key never reaches paging.
    let tz = utc_tz();
    let mut picker = super::picker::ExportPicker::new(day_anchor("2026-10-08"));
    picker.start_editing();
    assert!(picker.is_typing());
    let pos_before = picker.caret.pos;
    assert!(picker.edit_key("left", false, false));
    assert_eq!(picker.caret.pos, pos_before - 1);

    picker.select_range();
    picker.start_range_editing(RangeEnd::From);
    assert!(picker.is_typing());
    let range_pos = picker.range.from_caret.pos;
    assert!(picker.range.edit_key("left", false, false));
    assert_eq!(picker.range.from_caret.pos, range_pos - 1);
    assert!(picker.range.commit(&tz));
    assert!(!picker.is_typing(), "committed range field closes editing");
}

#[test]
fn preview_ids_helpers_match_core_scoped_and_range_export_order() {
    let snap = preview_snapshot();
    assert_eq!(
        preview_ids(&snap, ExportScope::Week, day_anchor("2026-10-08")),
        vec!["e2".to_string(), "e3".to_string()]
    );
    assert_eq!(
        preview_ids(&snap, ExportScope::Week, day_anchor("2026-09-30")),
        vec!["e1".to_string()]
    );
    assert_eq!(
        preview_ids(&snap, ExportScope::Month, day_anchor("2026-09-30")),
        vec!["e1".to_string()]
    );
    assert_eq!(
        preview_ids(&snap, ExportScope::Month, day_anchor("2026-10-08")),
        vec!["e2".to_string(), "e3".to_string()]
    );
    let all = vec!["e1".to_string(), "e2".to_string(), "e3".to_string()];
    assert_eq!(
        preview_ids(&snap, ExportScope::All, day_anchor("2026-09-30")),
        all
    );
    assert_eq!(
        preview_ids(&snap, ExportScope::All, day_anchor("2026-10-08")),
        all
    );

    // Range parity (#133): preview holds the file's entries in its order,
    // inclusive at both boundary days and oldest first.
    let from = day_anchor("2026-09-30");
    let to = day_anchor("2026-10-15");
    assert_eq!(preview_range_ids(&snap, from, to), all);
    assert_eq!(
        preview_range_ids(&snap, day_anchor("2026-10-06"), day_anchor("2026-10-06")),
        vec!["e2".to_string()]
    );
    assert_eq!(
        preview_range_ids(&snap, day_anchor("2026-10-07"), day_anchor("2026-09-30")),
        Vec::<String>::new(),
        "a backwards range previews nothing, like the empty file"
    );

    // And a full CSV round-trip over a snapshot produces identical ids to
    // paging through the cached preview one page at a time.
    let store = store_from_snapshot(&snap);
    let csv = export_csv_at(&store, ExportScope::All, from, &utc_tz());
    let mut state = ExportState::new(from);
    state.picker.set_scope(ExportScope::All, &utc_tz());
    load_preview(&mut state, csv);
    let paged: Vec<String> = preview_page_slice(&state.preview_entries, state.preview_page)
        .iter()
        .map(|item| item.id.clone())
        .collect();
    assert_eq!(paged, all);
}
