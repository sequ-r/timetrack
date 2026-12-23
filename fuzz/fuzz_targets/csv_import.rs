/* fuzz/csv_import.rs
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

#![no_main]

use libfuzzer_sys::fuzz_target;
use timetrack_core::{
    CSV_HEADER, ImportedEntry, MAX_DESCRIPTION_CHARS, MAX_NOTE_CHARS, MAX_PROJECT_NAME_CHARS, Tz,
    instant_in_range, parse_export_csv,
};

fn check_row_invariants(rows: &[ImportedEntry]) {
    for row in rows {
        // `parse_export_csv` refuses `ended_at < started_at` and instants
        // outside `instant_in_range` before pushing any row.
        assert!(
            row.ended_at >= row.started_at,
            "imported row has negative duration: start={} end={}",
            row.started_at,
            row.ended_at,
        );
        assert!(instant_in_range(row.started_at), "started_at out of range");
        assert!(instant_in_range(row.ended_at), "ended_at out of range");

        // Project and description are trimmed and pass `check_text`
        // (non-empty for project; no control chars; bounded char count).
        assert!(!row.project.is_empty(), "imported project is blank");
        assert_eq!(row.project.trim(), row.project, "project must be trimmed");
        assert!(
            !row.project.chars().any(char::is_control),
            "project contains control characters",
        );
        assert!(
            row.project.chars().count() <= MAX_PROJECT_NAME_CHARS,
            "project exceeds MAX_PROJECT_NAME_CHARS",
        );

        assert_eq!(
            row.description.trim(),
            row.description,
            "description must be trimmed"
        );
        assert!(
            !row.description.chars().any(char::is_control),
            "description contains control characters",
        );
        assert!(
            row.description.chars().count() <= MAX_DESCRIPTION_CHARS,
            "description exceeds MAX_DESCRIPTION_CHARS",
        );

        if let Some(note) = &row.note {
            assert!(
                !note.chars().any(char::is_control),
                "note contains control characters",
            );
            assert!(
                note.chars().count() <= MAX_NOTE_CHARS,
                "note exceeds MAX_NOTE_CHARS"
            );
        }
    }
}

fuzz_target!(|data: &[u8]| {
    const MAX_INPUT_BYTES: usize = 256 * 1024;
    if data.len() > MAX_INPUT_BYTES {
        return;
    }
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let tz = if data.first() == Some(&0xFF) {
        Tz::parse("Europe/Rome").expect("Europe/Rome is a bundled IANA zone")
    } else {
        Tz::utc()
    };

    if let Ok(rows) = parse_export_csv(text, &tz) {
        check_row_invariants(&rows);
    }

    // Row-level mutations from a non-header-leading seed would otherwise die
    // on BadHeader; also test the input as CSV rows under the real header.
    if !text.starts_with(CSV_HEADER) {
        let with_header = format!("{CSV_HEADER}\n{text}");
        if let Ok(rows) = parse_export_csv(&with_header, &tz) {
            check_row_invariants(&rows);
        }
    }
});
