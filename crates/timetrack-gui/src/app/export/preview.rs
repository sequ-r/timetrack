/* gui/app/export/preview.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Export preview paging and cached preview entries (#223).
//!
//! The preview fetches the exact scoped CSV from the service thread once per
//! export scope / anchor / custom range change (and on store updates while
//! the Export tab is open), caches every entry of that CSV in `ExportState`
//! oldest first, and slices one page of 20 entries locally. Page turns never
//! touch the service, and `render` never fetches.

use super::ExportState;
use crate::app::TimetrackView;
use crate::app::service::{Action, ExportCall, export_range_request, export_request, now_ms};
use crate::app::state::snapshot_tz;
use crate::app::status::StatusMsg;
use crate::app::tabs::Tab;
use timetrack_core::parse_export_preview;

/// Entries shown on one preview page.
pub(crate) const PREVIEW_PAGE_SIZE: usize = 20;

/// How many pages `total` entries take (0 entries have 0 pages).
pub(crate) fn preview_page_count(total: usize) -> usize {
    total.div_ceil(PREVIEW_PAGE_SIZE)
}

/// Clamp a 0-based page index to a valid page for `total` entries (`0` when
/// empty), so a stale index never points past the end of a smaller scope.
pub(crate) fn clamp_preview_page(page: usize, total: usize) -> usize {
    let pages = preview_page_count(total);
    if pages == 0 { 0 } else { page.min(pages - 1) }
}

/// The entries on `page` (clamped first), up to `PREVIEW_PAGE_SIZE` of them,
/// in the oldest-first order of the export file.
pub(crate) fn preview_page_slice<T>(entries: &[T], page: usize) -> &[T] {
    let total = entries.len();
    if total == 0 {
        return &entries[0..0];
    }
    let start = clamp_preview_page(page, total) * PREVIEW_PAGE_SIZE;
    let end = start.saturating_add(PREVIEW_PAGE_SIZE).min(total);
    &entries[start..end]
}

/// 1-based inclusive ordinals `(first, last)` of the entries on `page`, or
/// `None` when the scope holds no entries.
pub(crate) fn preview_page_ordinals(total: usize, page: usize) -> Option<(usize, usize)> {
    if total == 0 {
        return None;
    }
    let first = clamp_preview_page(page, total) * PREVIEW_PAGE_SIZE + 1;
    let last = (first + PREVIEW_PAGE_SIZE - 1).min(total);
    Some((first, last))
}

/// The preview position line: `entries 21–40 of 213`, or `No entries in this
/// scope` for an empty scope (never underflows).
pub(crate) fn preview_position_label(total: usize, page: usize) -> String {
    match preview_page_ordinals(total, page) {
        Some((first, last)) => format!("entries {first}–{last} of {total}"),
        None => "No entries in this scope".to_string(),
    }
}

/// Preview paging key step for an unmodified non-text keystroke: Left pages
/// back (-1), Right pages forward (+1). Callers invoke it only on the Export
/// tab after text-field editing and modal branches have had the key, so
/// Left/Right inside an open day field only moves the caret.
pub(crate) fn preview_page_key_delta(
    key: &str,
    ctrl: bool,
    alt: bool,
    platform: bool,
) -> Option<isize> {
    if ctrl || alt || platform {
        return None;
    }
    match key {
        "left" => Some(-1),
        "right" => Some(1),
        _ => None,
    }
}

impl ExportState {
    /// Record a new preview fetch. Returns the monotonic request id the
    /// response must carry to be accepted. `reset_page` (an export scope,
    /// anchor or custom range change) rewinds to page 0 and drops the old
    /// scope's entries; a same-selection data refresh keeps the page.
    pub(crate) fn start_preview_request(&mut self, reset_page: bool) -> u64 {
        self.preview_request_id = self.preview_request_id.saturating_add(1);
        self.preview_loading = true;
        self.preview_error = None;
        if reset_page {
            self.preview_page = 0;
            self.preview_entries.clear();
        }
        self.preview_request_id
    }

    /// Fold a fetched preview CSV (or its fetch error) into state. Ignores
    /// replies from superseded requests so a slow older fetch never replaces
    /// a newer export scope's preview. Always clamps the page to the new list.
    pub(crate) fn apply_preview_result(
        &mut self,
        request_id: u64,
        result: Result<String, String>,
    ) -> bool {
        if request_id != self.preview_request_id {
            return false;
        }
        self.preview_loading = false;
        match result {
            Ok(csv) => match parse_export_preview(&csv) {
                Some(items) => {
                    self.preview_entries = items;
                    self.preview_error = None;
                    self.preview_page =
                        clamp_preview_page(self.preview_page, self.preview_entries.len());
                    true
                }
                None => {
                    self.preview_entries.clear();
                    self.preview_page = 0;
                    self.preview_error = Some("could not read export preview CSV".to_string());
                    true
                }
            },
            Err(text) => {
                self.preview_entries.clear();
                self.preview_page = 0;
                self.preview_error = Some(text);
                true
            }
        }
    }

    /// The current page clamped against the cached entries (always valid for
    /// slicing and labels, even before a background refresh lands).
    pub(crate) fn current_preview_page(&self) -> usize {
        clamp_preview_page(self.preview_page, self.preview_entries.len())
    }

    /// Jump to a 0-based page, clamped to the cached entries.
    pub(crate) fn set_preview_page(&mut self, page: usize) {
        self.preview_page = clamp_preview_page(page, self.preview_entries.len());
    }

    /// Step one page back (`delta < 0`) or forward (`delta > 0`), clamping at
    /// the first and last page instead of wrapping or running off the end.
    pub(crate) fn page_preview_by(&mut self, delta: isize) {
        let current = self.current_preview_page();
        let next = if delta < 0 {
            current.saturating_sub(delta.unsigned_abs())
        } else {
            current.saturating_add(delta as usize)
        };
        self.set_preview_page(next);
    }
}

impl TimetrackView {
    /// Queue one background fetch of the current export scope's CSV for the
    /// preview cache. Only runs on the visible Export tab, never per page turn
    /// and never from `render`. `reset_page` is true on scope, anchor or
    /// custom range changes, false on store refreshes of the same selection.
    pub(crate) fn request_export_preview(&mut self, reset_page: bool) {
        if self.tab != Tab::Export || self.settings_open {
            return;
        }
        let tz = match snapshot_tz(&self.cache.snapshot) {
            Ok(tz) => tz,
            Err(e) => {
                self.status = Some(StatusMsg::local(e.to_string()));
                return;
            }
        };
        let call = if self.export.picker.is_range() {
            let range = &self.export.picker.range;
            ExportCall::Range(export_range_request(range.from_ms, range.to_ms, &tz))
        } else {
            ExportCall::Scoped(export_request(
                self.export.picker.scope,
                self.export.picker.anchor_ms,
                now_ms(),
                &tz,
            ))
        };
        let request_id = self.export.start_preview_request(reset_page);
        self.send(Action::PreviewExport { request_id, call });
    }

    /// Turn one preview page locally (Previous / Next / Left / Right).
    pub(crate) fn page_export_preview(&mut self, delta: isize) {
        self.export.page_preview_by(delta);
    }
}
