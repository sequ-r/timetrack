/* gui/app/export.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! The Export tab's state: the scope-plus-anchor picker and the system save
//! pipeline that writes a fetched CSV where the user confirms.

pub mod picker;
pub mod preview;
pub mod save;

#[cfg(test)]
mod tests;

use self::picker::ExportPicker;
use timetrack_core::ExportPreviewItem;

/// Grouped export UI state owned by `TimetrackView`.
pub(crate) struct ExportState {
    /// The Export tab's scope-plus-anchor picker (spec #19). The anchor
    /// defaults to now at view creation; all time ignores it.
    pub(crate) picker: ExportPicker,
    /// Where the last export save went, and whether the portal granted it.
    /// `None` before the first save. Drives the Export tab's location line:
    /// a portal grant names its chosen path, anything else (direct save or
    /// no save yet) keeps the home-directory wording.
    pub(crate) last_dest: Option<String>,
    pub(crate) last_via_portal: bool,
    /// Every entry of the current preview export's CSV, oldest first as in
    /// the file (#223). Paging slices this list locally, never the service.
    pub(crate) preview_entries: Vec<ExportPreviewItem>,
    /// Zero-based page index into `preview_entries` (clamped before slicing).
    pub(crate) preview_page: usize,
    /// Monotonic id of the latest preview request sent (stale replies that
    /// do not match it are ignored).
    pub(crate) preview_request_id: u64,
    /// Whether a preview fetch is currently in flight.
    pub(crate) preview_loading: bool,
    /// Last preview fetch/parse error, shown inside the preview card.
    pub(crate) preview_error: Option<String>,
}

impl ExportState {
    pub(crate) fn new(now_ms: i64) -> Self {
        Self {
            picker: ExportPicker::new(now_ms),
            last_dest: None,
            last_via_portal: false,
            preview_entries: Vec::new(),
            preview_page: 0,
            preview_request_id: 0,
            preview_loading: false,
            preview_error: None,
        }
    }
}
