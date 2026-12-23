/* fuzz/ics_parse.rs
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

#![no_main]

use libfuzzer_sys::fuzz_target;
use timetrack_core::{ExternalItem, Tz, parse_ics, parse_ics_in_window};

/// Fixed window [2026-01-01T00:00:00Z, +366 days) so recurrence expansion
/// is deterministic and bounded.
const WINDOW_FROM_MS: i64 = 1_767_225_600_000;
const WINDOW_UNTIL_MS: i64 = 1_798_848_000_000;

fn check_item_invariants(items: &[ExternalItem]) {
    for item in items {
        // `component_uid` trims the UID and refuses blank ones.
        assert!(!item.uid.is_empty(), "emitted item has an empty UID");
        // `parse_base` and `override_item` both refuse `ended <= started`.
        assert!(
            item.ended_at > item.started_at,
            "emitted item has non-positive duration: start={} end={}",
            item.started_at,
            item.ended_at,
        );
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
    // TEMPORARY ASCII-only guard (#218): initial fuzzing immediately found two
    // pre-existing char-boundary panics in timetrack-core ics.rs on non-ASCII
    // values (prop_instant slices time[..6] at byte index 6, ics.rs:1184; and
    // UNTIL slices &v[0..4]/&v[4..6] after checking only v.len() == 8,
    // ics.rs:663). Without this guard libFuzzer hits the same known panic in
    // seconds and stops before exploring recurrence/override logic. ASCII
    // inputs still exercise all property, parameter, folding, RRULE and
    // override syntax (every byte boundary is a char boundary in ASCII text).
    // Remove once those slices are fixed in ics.rs.
    // Tracked for removal in #230 (two UTF-8 slice panics found by this fuzzer).
    if !text.is_ascii() {
        return;
    }

    // Pick a pure, fixed zone from the first byte (no environment reads).
    let tz = match data.first() {
        Some(1) => Tz::parse("Europe/Rome").expect("Europe/Rome is a bundled IANA zone"),
        Some(2) => Tz::fixed_ms(5 * 3_600_000 + 30 * 60_000),
        _ => Tz::utc(),
    };

    if let Ok(parsed) = parse_ics_in_window(text, &tz, WINDOW_FROM_MS, WINDOW_UNTIL_MS) {
        check_item_invariants(&parsed.items);
        for item in &parsed.items {
            // Every emission path in `emit_group`/`items_from_props` filters
            // on `started < until_ms && ended > from_ms`.
            assert!(
                item.started_at < WINDOW_UNTIL_MS && item.ended_at > WINDOW_FROM_MS,
                "windowed parse emitted item outside window: start={} end={}",
                item.started_at,
                item.ended_at,
            );
        }
    }

    // Also drive the unbounded public entry point (internally capped by
    // MAX_OCCURRENCES / MAX_PERIODS / MAX_CANDIDATES).
    if let Ok(parsed) = parse_ics(text, &tz) {
        check_item_invariants(&parsed.items);
    }
});
