/* core/tests/property.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Property-based tests for CSV export/import round-trips and iCalendar parser
//! robustness (#217, ADR 0009, REQUIREMENTS §10 and §19).
//!
//! Lives under src/tests/ so scripts/check-arch.sh's module line ceiling only
//! counts production modules. proptest is a dev-dependency only: the core's
//! normal dependency graph stays randomness-free (§13).

use std::collections::BTreeSet;

use proptest::prelude::*;

use crate::ics::{IcsParse, parse_ics, parse_ics_in_window};
use crate::{
    CSV_HEADER, Entry, EntrySource, ExportScope, ImportError, ImportedEntry, MAX_DESCRIPTION_CHARS,
    MAX_NOTE_CHARS, MAX_PROJECT_NAME_CHARS, Project, Store, Tz, entries_in_scope_at, export_csv,
    export_csv_at, format_local_iso8601, instant_in_range, parse_export_csv,
};

// ---------------------------------------------------------------------------
// CSV export -> parse_export_csv
// ---------------------------------------------------------------------------

/// Pieces with no control characters. Quotes, commas, semicolons, emoji,
/// accented letters, backslashes and leading formula markers are all included.
fn lossless_piece() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec![
        "a", "b", "Work", "0", "é", "☕", "🦀", "会", ",", ";", "\"", "'", "=", "+", "-", "@",
        "\\", " ", "  ",
    ])
}

/// Pieces including line breaks, tabs, control characters, leading apostrophes
/// before formula markers, and whitespace runs. Used for contract testing of
/// what import refuses or trims.
fn wild_piece() -> impl Strategy<Value = &'static str> {
    prop_oneof![
        4 => prop::sample::select(vec![
            "a", "Work", "é", "☕", "🦀", "会議", ",", ";", "\"", "'", "=", "+", "-", "@", "\\", " ",
        ]),
        2 => prop::sample::select(vec![
            "\n", "\r\n", "\r", "\t", "\u{7}", "\u{1b}", "'=", "'  +", "'@", "''=",
        ]),
        1 => Just("\0"),
    ]
}

fn text_from_pieces(max_pieces: usize) -> impl Strategy<Value = String> {
    prop::collection::vec(lossless_piece(), 0..=max_pieces).prop_map(|pieces| pieces.concat())
}

fn wild_text(max_pieces: usize) -> impl Strategy<Value = String> {
    prop::collection::vec(wild_piece(), 0..=max_pieces).prop_map(|pieces| pieces.concat())
}

/// Normalize free text to a fixed point of export -> import text handling:
/// trimmed, and without a user-authored leading apostrophe that
/// unneutralize_formula would mistake for TimeTrack's formula escape.
fn storable_text(raw: &str, fallback: &str) -> String {
    let t = raw.trim();
    let unescaped = match t.strip_prefix('\'') {
        Some(rest)
            if rest
                .trim_start_matches([' ', '\t', '\r'])
                .starts_with(['=', '+', '-', '@']) =>
        {
            rest.trim()
        }
        _ => t,
    };
    if unescaped.is_empty() {
        fallback.to_string()
    } else {
        unescaped.to_string()
    }
}

/// The documented parse_export_csv text oracle: neutralize_formula on export
/// adds one leading apostrophe before `= + - @` (after spaces/tabs/CR), and
/// import removes one such apostrophe via unneutralize_formula and then trims
/// as the mutation rules do. Verified against parse_export_csv itself in
/// csv_oracle_matches_documented_examples below.
fn expected_import_text(raw: &str) -> String {
    let neutralized = if raw
        .trim_start_matches([' ', '\t', '\r'])
        .starts_with(['=', '+', '-', '@'])
    {
        format!("'{raw}")
    } else {
        raw.to_string()
    };
    let unescaped = match neutralized.strip_prefix('\'') {
        Some(rest)
            if rest
                .trim_start_matches([' ', '\t', '\r'])
                .starts_with(['=', '+', '-', '@']) =>
        {
            rest.to_string()
        }
        _ => neutralized,
    };
    unescaped.trim().to_string()
}

fn expected_import_note(raw: Option<&str>) -> Option<String> {
    // parse_export_csv maps an empty note column to None and otherwise keeps
    // Some(unneutralize(field).trim()), even when trim yields "".
    raw.filter(|n| !n.is_empty()).map(expected_import_text)
}

/// First instant in tz whose local wall clock matches orig_ms's formatted stamp
/// (independent of parse_export_csv; mirrors parse_moment's first-occurrence rule).
fn first_local_instant(orig_ms: i64, tz: &Tz) -> i64 {
    let orig_wall = format_local_iso8601(orig_ms, tz);
    let wall_naive = orig_ms + tz.offset_at_ms(orig_ms);
    let offsets: BTreeSet<i64> = [
        -7_200_000i64,
        -3_600_000,
        -60_000,
        0,
        60_000,
        3_600_000,
        7_200_000,
    ]
    .into_iter()
    .map(|d| tz.offset_at_ms(orig_ms + d))
    .collect();
    let mut candidates: Vec<i64> = offsets
        .into_iter()
        .map(|off| wall_naive - off)
        .filter(|cand| format_local_iso8601(*cand, tz) == orig_wall)
        .collect();
    candidates.sort_unstable();
    candidates
        .first()
        .copied()
        .expect("orig_ms itself is always a matching candidate")
}

fn fixed_tz_strategy() -> impl Strategy<Value = Tz> {
    prop_oneof![
        Just(Tz::utc()),
        Just(Tz::fixed_ms(3_600_000)),
        Just(Tz::fixed_ms(-5 * 3_600_000)),
        Just(Tz::fixed_ms(5 * 3_600_000 + 1_800_000)),
        Just(Tz::fixed_ms(-9 * 3_600_000 - 1_800_000)),
    ]
}

fn source_strategy() -> impl Strategy<Value = EntrySource> {
    prop_oneof![
        Just(EntrySource::Manual),
        Just(EntrySource::QuickAdd),
        Just(EntrySource::External),
    ]
}

fn scope_strategy() -> impl Strategy<Value = ExportScope> {
    prop_oneof![
        Just(ExportScope::All),
        Just(ExportScope::Week),
        Just(ExportScope::Month),
    ]
}

proptest! {
    #[test]
    fn csv_export_import_roundtrip_exact_in_fixed_zones(
        project_specs in prop::collection::vec(text_from_pieces(24), 1..=5),
        raw_entries in prop::collection::vec(
            (
                0usize..5,
                text_from_pieces(40),
                1_700_000_000_000i64..1_800_000_000_000i64,
                1i64..=720,
                source_strategy(),
                prop::option::of(text_from_pieces(50)),
            ),
            0..=16,
        ),
        scope in scope_strategy(),
        anchor_offset_days in -40i64..=40,
        tz in fixed_tz_strategy(),
    ) {
        let anchor = 1_750_000_000_000i64 + anchor_offset_days * 86_400_000;
        let mut store = Store::default();
        let mut names = BTreeSet::new();
        for (idx, raw_name) in project_specs.iter().enumerate() {
            let mut name = storable_text(raw_name, "Project");
            if !names.insert(name.clone()) {
                name = format!("{name} {idx}");
                names.insert(name.clone());
            }
            store.projects.push(Project {
                id: format!("proj-{idx}"),
                name,
                colour: None,
                archived: false,
            });
        }

        for (idx, (p_idx, raw_desc, raw_start, dur_min, source, raw_note)) in
            raw_entries.iter().enumerate()
        {
            // Whole-second timestamps, well inside years 0001..=9999.
            let started_at = raw_start - raw_start.rem_euclid(1_000);
            let ended_at = started_at + dur_min * 60_000;
            let project_id = format!("proj-{}", p_idx % store.projects.len());
            let note = raw_note
                .as_deref()
                .map(|n| storable_text(n, ""))
                .filter(|n| !n.is_empty());
            store.entries.push(Entry {
                id: format!("entry-{idx}"),
                project_id,
                description: storable_text(raw_desc, ""),
                started_at,
                ended_at,
                source: *source,
                note,
            });
        }

        let csv = export_csv_at(&store, scope, anchor, &tz);
        let parsed = parse_export_csv(&csv, &tz)
            .expect("rule-valid whole-second fixed-zone entries must import cleanly");

        let expected_entries = entries_in_scope_at(&store, scope, anchor, &tz);
        let expected: Vec<ImportedEntry> = expected_entries
            .iter()
            .map(|e| ImportedEntry {
                project: store.project(&e.project_id).expect("project exists").name.clone(),
                description: e.description.clone(),
                started_at: e.started_at,
                ended_at: e.ended_at,
                source: e.source,
                note: e.note.clone(),
            })
            .collect();

        prop_assert_eq!(parsed.len(), expected.len());
        prop_assert_eq!(&parsed, &expected, "export->parse must round-trip every field oldest-first");

        // The compatibility wrapper export_csv takes the same anchor for scopes.
        let csv_wrapper = export_csv(&store, scope, anchor, &tz);
        prop_assert_eq!(&csv_wrapper, &csv);
        prop_assert_eq!(
            parse_export_csv(&csv_wrapper, &tz).unwrap(),
            expected,
            "export_csv wrapper round-trips identically"
        );
    }

    #[test]
    fn csv_roundtrip_preserves_wall_clock_strings_in_rome_across_dst(
        raw_entries in prop::collection::vec(
            (
                text_from_pieces(30),
                // Span both 2026 Rome DST transitions (Mar 29 and Oct 25).
                1_772_323_200_000i64..1_793_030_400_000i64,
                1i64..=600,
                source_strategy(),
                prop::option::of(text_from_pieces(30)),
            ),
            1..=20,
        ),
    ) {
        let tz = Tz::parse("Europe/Rome").unwrap();
        let mut store = Store::default();
        store.projects.push(Project {
            id: "p-rome".into(),
            name: "Città ☕".into(),
            colour: None,
            archived: false,
        });
        for (idx, (raw_desc, raw_start, dur_min, source, raw_note)) in raw_entries.iter().enumerate() {
            let started_at = raw_start - raw_start.rem_euclid(1_000);
            let ended_at = started_at + dur_min * 60_000;
            store.entries.push(Entry {
                id: format!("e-{idx}"),
                project_id: "p-rome".into(),
                description: storable_text(raw_desc, ""),
                started_at,
                ended_at,
                source: *source,
                note: raw_note
                    .as_deref()
                    .map(|n| storable_text(n, ""))
                    .filter(|n| !n.is_empty()),
            });
        }

        let csv = export_csv_at(&store, ExportScope::All, 0, &tz);
        let result = parse_export_csv(&csv, &tz);
        let expected_entries = entries_in_scope_at(&store, ExportScope::All, 0, &tz);

        // In the repeated fall-back hour both wall clocks resolve to their first
        // occurrence (parse_moment's documented rule). An entry spanning that fold
        // can therefore resolve to ended < started (e.g. 02:37 CEST -> 02:00 CET),
        // which parse_export_csv's documented rule check refuses as a negative
        // duration. Otherwise every field and instant round-trips exactly.
        let expected: Vec<ImportedEntry> = expected_entries
            .iter()
            .map(|e| ImportedEntry {
                project: "Città ☕".into(),
                description: e.description.clone(),
                started_at: first_local_instant(e.started_at, &tz),
                ended_at: first_local_instant(e.ended_at, &tz),
                source: e.source,
                note: e.note.clone(),
            })
            .collect();
        let all_non_negative = expected.iter().all(|r| r.ended_at >= r.started_at);

        if all_non_negative {
            let parsed = result.expect("non-negative resolved Rome intervals must parse");
            prop_assert_eq!(&parsed, &expected);
            for (row, orig) in parsed.iter().zip(expected_entries.iter()) {
                prop_assert_eq!(
                    format_local_iso8601(row.started_at, &tz),
                    format_local_iso8601(orig.started_at, &tz)
                );
                prop_assert_eq!(
                    format_local_iso8601(row.ended_at, &tz),
                    format_local_iso8601(orig.ended_at, &tz)
                );
            }
        } else {
            match result {
                Err(ImportError::Row { reason, .. }) => {
                    prop_assert!(reason.contains("end before it starts"), "reason: {reason}");
                }
                other => prop_assert!(false, "expected NegativeDuration row refusal, got {other:?}"),
            }
        }
    }

    #[test]
    fn csv_import_enforces_rule_contract_on_arbitrary_stored_text(
        project_names in prop::collection::vec(
            prop_oneof![
                16 => wild_text(20),
                1 => Just("p".repeat(MAX_PROJECT_NAME_CHARS + 3)),
            ],
            1..=4,
        ),
        raw_entries in prop::collection::vec(
            (
                0usize..4,
                prop_oneof![
                    16 => wild_text(25),
                    1 => Just("d".repeat(MAX_DESCRIPTION_CHARS + 5)),
                ],
                1_700_000_000_000i64..1_800_000_000_000i64,
                prop_oneof![Just(0u32), Just(7u32), Just(999u32)],
                -120i64..=10_000, // duration in minutes; negative is sometimes injected
                source_strategy(),
                prop::option::of(prop_oneof![
                    16 => wild_text(30),
                    1 => Just("n".repeat(MAX_NOTE_CHARS + 5)),
                ]),
            ),
            1..=12,
        ),
        tz in fixed_tz_strategy(),
    ) {
        let mut store = Store::default();
        for (idx, name) in project_names.iter().enumerate() {
            store.projects.push(Project {
                id: format!("p-{idx}"),
                name: name.clone(),
                colour: None,
                archived: false,
            });
        }

        for (idx, (p_idx, desc, raw_start, ms_jitter, dur_min, source, raw_note)) in
            raw_entries.iter().enumerate()
        {
            let started_at = (raw_start - raw_start.rem_euclid(1_000)) + (*ms_jitter as i64);
            let ended_at = started_at + dur_min * 60_000;
            store.entries.push(Entry {
                id: format!("e-{idx}"),
                project_id: format!("p-{}", p_idx % project_names.len()),
                description: desc.clone(),
                started_at,
                ended_at,
                source: *source,
                note: raw_note.clone(),
            });
        }

        let csv = export_csv_at(&store, ExportScope::All, 0, &tz);
        let result = parse_export_csv(&csv, &tz);

        // Compute expected outcome from parse_export_csv's documented contract:
        // timestamps resolve to whole local seconds; text is un-neutralized and
        // trimmed as rules would store it; every row must pass rule checks or the
        // whole file is refused with ImportError::Row before any entry is returned.
        let ordered = entries_in_scope_at(&store, ExportScope::All, 0, &tz);
        let mut expected = Vec::new();
        let mut all_valid = true;
        for e in &ordered {
            let project_name = &store.project(&e.project_id).unwrap().name;
            let ps = e.started_at - e.started_at.rem_euclid(1_000);
            let pe = e.ended_at - e.ended_at.rem_euclid(1_000);
            let proj = expected_import_text(project_name);
            let desc = expected_import_text(&e.description);
            let note = expected_import_note(e.note.as_deref());

            let note_ok = note.as_ref().is_none_or(|n| {
                n.chars().count() <= MAX_NOTE_CHARS && !n.chars().any(char::is_control)
            });
            let row_ok = instant_in_range(ps)
                && instant_in_range(pe)
                && pe >= ps
                && !proj.is_empty()
                && proj.chars().count() <= MAX_PROJECT_NAME_CHARS
                && !proj.chars().any(char::is_control)
                && desc.chars().count() <= MAX_DESCRIPTION_CHARS
                && !desc.chars().any(char::is_control)
                && note_ok;
            if !row_ok {
                all_valid = false;
            }
            expected.push(ImportedEntry {
                project: proj,
                description: desc,
                started_at: ps,
                ended_at: pe,
                source: e.source,
                note,
            });
        }

        if all_valid {
            let rows = result.expect("all rows satisfy documented import rules");
            prop_assert_eq!(&rows, &expected);
        } else {
            prop_assert!(
                matches!(result, Err(ImportError::Row { .. })),
                "bad rows must refuse the whole file as ImportError::Row, got: {result:?}"
            );
        }

        prop_assert!(csv.starts_with(CSV_HEADER));
    }

    #[test]
    fn csv_parser_never_panics_on_mutated_exports(
        base_bytes in prop::collection::vec(
            prop_oneof![
                prop::sample::select(vec![b'"', b',', b'\'', b'\n', b'\r', b'=', b'+', b'-', b'@', b'T', b':', b'9', b'\t']),
                0u8..128,
            ],
            0..24,
        ),
        seed in 0usize..3,
    ) {
        let bases = [
            format!("{CSV_HEADER}\ne1,Work,review,2026-10-05T10:00:00,2026-10-05T11:00:00,01:00:00,60,manual,\n"),
            format!("{CSV_HEADER}\ne1,\"=SUM(A1:A2)\",\"said \"\"hi, there\"\"\",2026-10-05T10:00:00,2026-10-05T12:00:00,02:00:00,120,quick_add,\"note\nline\"\n"),
            format!("{CSV_HEADER}\ne1,@SUM(1+1),x,2026-10-25T02:30:00,2026-10-25T03:00:00,00:30:00,30,external,=1+1\n"),
        ];
        let base = &bases[seed];
        let mut chars: Vec<char> = base.chars().collect();
        for (i, b) in base_bytes.iter().enumerate() {
            let c = char::from(*b);
            let at = (i * 17 + *b as usize) % (chars.len() + 1);
            match i % 3 {
                0 => chars.insert(at, c),
                1 if !chars.is_empty() => {
                    chars.remove(at.min(chars.len() - 1));
                }
                _ => {
                    if !chars.is_empty() {
                        let last = at.min(chars.len() - 1);
                        chars[last] = c;
                    }
                }
            }
        }
        let text: String = chars.into_iter().collect();
        for tz in [Tz::utc(), Tz::parse("Europe/Rome").unwrap(), Tz::fixed_ms(-3_600_000)] {
            if let Ok(rows) = parse_export_csv(&text, &tz) {
                for r in &rows {
                    prop_assert!(!r.project.is_empty());
                    prop_assert!(!r.project.chars().any(char::is_control));
                    prop_assert!(!r.description.chars().any(char::is_control));
                    prop_assert!(r.ended_at >= r.started_at);
                    prop_assert!(instant_in_range(r.started_at));
                    prop_assert!(instant_in_range(r.ended_at));
                }
            }
        }
    }
}

#[test]
fn csv_rome_fall_back_fold_wall_clock_inversion_is_refused_and_utc_roundtrips() {
    let rome = Tz::parse("Europe/Rome").unwrap();
    // 2026-10-25T00:30:00Z is 02:30 CEST (first pass through 02:30);
    // 2026-10-25T01:10:00Z is 02:10 CET (after the 03:00->02:00 fall-back).
    let start = 1_792_888_200_000i64;
    let end = 1_792_890_600_000i64;
    assert_eq!(
        end - start,
        40 * 60_000,
        "real elapsed duration is 40 minutes"
    );
    assert_eq!(format_local_iso8601(start, &rome), "2026-10-25T02:30:00");
    assert_eq!(format_local_iso8601(end, &rome), "2026-10-25T02:10:00");

    let mut store = Store::default();
    store.projects.push(Project {
        id: "p1".into(),
        name: "Work".into(),
        colour: None,
        archived: false,
    });
    store.entries.push(Entry {
        id: "e-fold".into(),
        project_id: "p1".into(),
        description: "fold spanning".into(),
        started_at: start,
        ended_at: end,
        source: EntrySource::Manual,
        note: None,
    });

    let csv_rome = export_csv_at(&store, ExportScope::All, 0, &rome);
    match parse_export_csv(&csv_rome, &rome) {
        Err(ImportError::Row { reason, .. }) => {
            assert!(reason.contains("end before it starts"), "{reason}");
        }
        other => panic!("expected fold-inversion refusal, got {other:?}"),
    }

    // With an explicit zone without folds (UTC), the exact instants round-trip.
    let utc = Tz::utc();
    let csv_utc = export_csv_at(&store, ExportScope::All, 0, &utc);
    let rows = parse_export_csv(&csv_utc, &utc).unwrap();
    assert_eq!(rows[0].started_at, start);
    assert_eq!(rows[0].ended_at, end);
}

#[test]
fn csv_oracle_matches_documented_examples() {
    let tz = Tz::utc();
    let cases = [
        ("Work", "Work"),
        ("=SUM(A1:A2)", "=SUM(A1:A2)"),
        ("  =2+2", "=2+2"),
        ("'plain", "'plain"),
        ("'  =2+2", "=2+2"),
        ("@SUM(1+1)", "@SUM(1+1)"),
        ("Work, Inc \"North\"", "Work, Inc \"North\""),
        ("Città ☕ 会議", "Città ☕ 会議"),
    ];
    for (input, expected) in cases {
        assert_eq!(
            expected_import_text(input),
            expected,
            "helper mismatch for {input:?}"
        );
        let csv = format!(
            "{CSV_HEADER}\ne1,{},{},2026-10-05T10:00:00,2026-10-05T11:00:00,01:00:00,60,manual,\n",
            crate::escape_field(input),
            crate::escape_field(input),
        );
        let rows = parse_export_csv(&csv, &tz).unwrap();
        assert_eq!(
            rows[0].project, expected,
            "project oracle mismatch for {input:?}"
        );
        assert_eq!(
            rows[0].description, expected,
            "description oracle mismatch for {input:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// iCalendar parser robustness and bounds
// ---------------------------------------------------------------------------

const ICS_SEEDS: &[&str] = &[
    "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:ev1@x\r\nSUMMARY:Design review\r\nDTSTART:20260105T100000Z\r\nDTEND:20260105T110000Z\r\nEND:VEVENT\r\nBEGIN:VTODO\r\nUID:task1@x\r\nSUMMARY:Write\\, then ship\r\nDTSTART:20260105T120000Z\r\nDURATION:PT30M\r\nEND:VTODO\r\nBEGIN:VEVENT\r\nUID:allday@x\r\nSUMMARY:Holiday\r\nDTSTART;VALUE=DATE:20260106\r\nDTEND;VALUE=DATE:20260107\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:rome-weekly@x\r\nSUMMARY:A rather long summary that is folded across lines for RFC\r\n 5545 compliance ☕\r\nDTSTART;TZID=Europe/Rome:20260105T100000\r\nDURATION:PT45M\r\nRRULE:FREQ=WEEKLY;COUNT=12;BYDAY=MO,WE;WKST=MO\r\nEXDATE;TZID=Europe/Rome:20260114T100000\r\nRDATE;TZID=Europe/Rome:20260220T150000\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:monthly-pos@x\r\nSUMMARY:First and last weekday\r\nDTSTART:20260105T090000Z\r\nDTEND:20260105T100000Z\r\nRRULE:FREQ=MONTHLY;INTERVAL=1;COUNT=30;BYDAY=MO,WE,FR;BYSETPOS=1,-1\r\nBYMONTH=1,3,6,9\r\nRDATE:20260210T100000Z,20260212T100000Z\r\nEXDATE:20260112T090000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:series@x\r\nSUMMARY:Series master\r\nDTSTART;TZID=Europe/Rome:20260105T093000\r\nDTEND;TZID=Europe/Rome:20260105T101500\r\nRRULE:FREQ=DAILY;COUNT=10\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:series@x\r\nRECURRENCE-ID;TZID=Europe/Rome:20260107T093000\r\nSUMMARY:Moved override\r\nDTSTART;TZID=Europe/Rome:20260107T140000\r\nDTEND;TZID=Europe/Rome:20260107T153000\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:series@x\r\nRECURRENCE-ID;TZID=Europe/Rome:20260108T093000\r\nSTATUS:CANCELLED\r\nSUMMARY:Cancelled\r\nDTSTART;TZID=Europe/Rome:20260108T093000\r\nDTEND;TZID=Europe/Rome:20260108T101500\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:todo-due@x\r\nSUMMARY:Yearly task\r\nDTSTART:20260201T080000Z\r\nDUE:20260201T100000Z\r\nRRULE:FREQ=YEARLY;COUNT=5;BYMONTH=2,11;BYDAY=1MO,-2FR\r\nEND:VTODO\r\nBEGIN:VEVENT\r\nUID:hours@x\r\nSUMMARY:ByHour\r\nDTSTART:20260105T100000Z\r\nDURATION:PT15M\r\nRRULE:FREQ=DAILY;COUNT=200;BYHOUR=8,12,18;BYMINUTE=0,30\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
];

const INSERT_TEXTS: &[&str] = &[
    ",",
    ";",
    ":",
    "\n",
    "\r",
    "\r\n ",
    " ",
    "\t",
    "B",
    "Y",
    "-",
    "T",
    "Z",
    "R",
    "D",
    "A",
    "0",
    "1",
    "2",
    "9",
    "9",
    "é",
    "🦀",
    "\\",
    "=",
    ".",
    "/",
    "BEGIN:VEVENT",
    "END:VTODO",
    "RRULE:FREQ=DAILY",
    "DTSTART:20260105T100000Z",
    "WKST=MO;",
    "BYSECOND=1",
    "COUNT=999999999999999",
];

const REPLACE_CHARS: &[char] = &[
    ':', ';', ',', '\n', '\r', ' ', 'B', 'Y', '-', 'T', 'Z', '0', '1', '9', 'R', 'D', 'F', 'é',
    '🦀', '\\', '=', '.', '"',
];

#[derive(Debug, Clone)]
enum IcsOp {
    Insert(usize, usize),
    Delete(usize),
    Replace(usize, usize),
    DuplicateSlice(usize, usize, usize),
    Truncate(usize),
    InsertFold(usize),
}

fn ics_op_strategy() -> impl Strategy<Value = IcsOp> {
    prop_oneof![
        (0usize..8192, 0usize..INSERT_TEXTS.len()).prop_map(|(i, t)| IcsOp::Insert(i, t)),
        (0usize..8192).prop_map(IcsOp::Delete),
        (0usize..8192, 0usize..REPLACE_CHARS.len()).prop_map(|(i, c)| IcsOp::Replace(i, c)),
        (0usize..8192, 0usize..48, 0usize..8192)
            .prop_map(|(s, l, at)| IcsOp::DuplicateSlice(s, l, at)),
        (0usize..8192).prop_map(IcsOp::Truncate),
        (0usize..8192).prop_map(IcsOp::InsertFold),
    ]
}

fn apply_ics_ops(mut chars: Vec<char>, ops: &[IcsOp]) -> String {
    for op in ops {
        let len = chars.len();
        match op {
            IcsOp::Insert(at, text_idx) => {
                let at = at % (len + 1);
                let ins: Vec<char> = INSERT_TEXTS[text_idx % INSERT_TEXTS.len()]
                    .chars()
                    .collect();
                chars.splice(at..at, ins);
            }
            IcsOp::Delete(at) => {
                if !chars.is_empty() {
                    let at = at % chars.len();
                    chars.remove(at);
                }
            }
            IcsOp::Replace(at, char_idx) => {
                if chars.is_empty() {
                    chars.push(REPLACE_CHARS[char_idx % REPLACE_CHARS.len()]);
                } else {
                    let at = at % chars.len();
                    chars[at] = REPLACE_CHARS[char_idx % REPLACE_CHARS.len()];
                }
            }
            IcsOp::DuplicateSlice(start, count, at) => {
                if !chars.is_empty() {
                    let start = start % chars.len();
                    let max_len = (chars.len() - start).min(48);
                    let count = count % (max_len + 1);
                    let slice: Vec<char> = chars[start..start + count].to_vec();
                    let at = at % (chars.len() + 1);
                    chars.splice(at..at, slice);
                }
            }
            IcsOp::Truncate(new_len) => {
                let new_len = new_len % (chars.len() + 1);
                chars.truncate(new_len);
            }
            IcsOp::InsertFold(at) => {
                let at = at % (len + 1);
                let fold: Vec<char> = "\r\n ".chars().collect();
                chars.splice(at..at, fold);
            }
        }
    }
    chars.into_iter().collect()
}

fn check_ics_item_invariants(parsed: &IcsParse) -> Result<(), TestCaseError> {
    for item in &parsed.items {
        prop_assert!(
            item.ended_at > item.started_at,
            "parser never emits non-positive intervals: {item:?}"
        );
        prop_assert!(!item.uid.is_empty(), "items always carry a non-blank UID");
    }
    Ok(())
}

proptest! {
    #[test]
    fn ics_parser_never_panics_and_respects_window_and_interval_invariants(
        seed_idx in 0usize..ICS_SEEDS.len(),
        ops in prop::collection::vec(ics_op_strategy(), 1..=15),
        use_rome in any::<bool>(),
    ) {
        let seed: String = ICS_SEEDS[seed_idx].to_string();
        let mutated = apply_ics_ops(seed.chars().collect(), &ops);
        let tz = if use_rome { Tz::parse("Europe/Rome").unwrap() } else { Tz::utc() };

        // Unbounded-window parse: never panics on hostile input.
        if let Ok(parsed) = parse_ics(&mutated, &tz) {
            check_ics_item_invariants(&parsed)?;
        }

        // Bounded-window parse: every emitted item must overlap the window
        // (start < until_ms and end > from_ms) and keep a positive interval.
        let from_ms = 1_767_225_600_000i64; // 2026-01-01T00:00:00Z
        let until_ms = from_ms + 90 * 86_400_000; // +90 days
        if let Ok(parsed) = parse_ics_in_window(&mutated, &tz, from_ms, until_ms) {
            check_ics_item_invariants(&parsed)?;
            for item in &parsed.items {
                prop_assert!(
                    item.started_at < until_ms && item.ended_at > from_ms,
                    "emitted item {item:?} must overlap requested window [{from_ms}, {until_ms})"
                );
            }
        }
    }

    #[test]
    fn ics_parser_handles_random_ascii_and_lossy_utf8_bytes(
        text in prop_oneof![
            prop::collection::vec(
                prop_oneof![
                    prop::char::range(' ', '~'),
                    Just('\n'),
                    Just('\r'),
                    Just('\t'),
                ],
                0..800,
            )
            .prop_map(|cs| cs.into_iter().collect::<String>()),
            any::<Vec<u8>>()
                .prop_map(|bytes| String::from_utf8_lossy(&bytes).into_owned()),
            prop::collection::vec(
                prop::sample::select(vec![
                    'B', 'E', 'G', 'I', 'N', 'V', 'C', 'A', 'L', 'D', 'R', 'T', 'S', 'U', 'M', 'Y',
                    ':', ';', ',', '-', '=', '\n', '\r', ' ', '0', '2', '6', 'Z', 'T', 'é',
                ]),
                0..600,
            )
            .prop_map(|cs| cs.into_iter().collect::<String>()),
        ],
    ) {
        let tz = Tz::utc();
        if let Ok(parsed) = parse_ics(&text, &tz) {
            check_ics_item_invariants(&parsed)?;
        }
        let from_ms = 1_767_225_600_000i64;
        let until_ms = from_ms + 30 * 86_400_000;
        if let Ok(parsed) = parse_ics_in_window(&text, &tz, from_ms, until_ms) {
            check_ics_item_invariants(&parsed)?;
            for item in &parsed.items {
                prop_assert!(item.started_at < until_ms && item.ended_at > from_ms);
            }
        }
    }

    #[test]
    fn ics_single_series_occurrences_are_sorted_and_capped(
        parts in prop::collection::vec(
            prop::sample::select(vec![
                "FREQ=DAILY", "FREQ=WEEKLY", "FREQ=MONTHLY", "FREQ=YEARLY",
                "FREQ=HOURLY", "INTERVAL=1", "INTERVAL=2", "INTERVAL=0", "INTERVAL=7",
                "INTERVAL=1000000000000000", "COUNT=1", "COUNT=50", "COUNT=5000", "COUNT=0",
                "UNTIL=20261231T235959Z", "UNTIL=20261231", "BYDAY=MO,WE,FR", "BYDAY=1MO,-1FR",
                "BYMONTH=1,3,7,12", "BYMONTHDAY=1,15,-1", "BYMONTHDAY=0", "BYHOUR=0,9,17,23",
                "BYMINUTE=0,15,30,45", "BYSETPOS=1,-1,2", "BYSETPOS=0", "WKST=MO", "WKST=SU",
                "BYSECOND=0", "BYSECOND=10", "BYYEARDAY=1", "BYWEEKNO=2", "BYFOO=1", "X-OTHER=1",
                "FREQ", "=", ";", "9", "99", "999999999999999999", "é",
            ]),
            1..=10,
        ),
        in_window in any::<bool>(),
    ) {
        let rrule = parts.join(";");
        let ics = format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:cap@example\r\nSUMMARY:Cap test\r\nDTSTART:20260105T100000Z\r\nDTEND:20260105T110000Z\r\nRRULE:{rrule}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        );
        let tz = Tz::utc();
        let from_ms = 1_767_225_600_000i64;
        let until_ms = from_ms + 365 * 86_400_000;
        let parsed = if in_window {
            parse_ics_in_window(&ics, &tz, from_ms, until_ms).unwrap()
        } else {
            parse_ics(&ics, &tz).unwrap()
        };

        // One UID group with one master and no overrides: occurrence_starts caps
        // starts at MAX_OCCURRENCES (512), sorts ascending, and dedups them.
        prop_assert!(
            parsed.items.len() <= 512,
            "occurrence cap exceeded: {} items for RRULE {rrule}",
            parsed.items.len()
        );
        for w in parsed.items.windows(2) {
            prop_assert!(
                w[0].started_at < w[1].started_at,
                "occurrences must be strictly ascending and deduped for RRULE {rrule}: {} then {}",
                w[0].started_at,
                w[1].started_at
            );
        }
        for item in &parsed.items {
            prop_assert_eq!(item.uid.as_str(), "cap@example");
            prop_assert!(item.ended_at > item.started_at);
            if in_window {
                prop_assert!(item.started_at < until_ms && item.ended_at > from_ms);
            }
        }
    }
}
