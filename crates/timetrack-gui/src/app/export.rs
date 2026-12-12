/* gui/app/export.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! The Export tab's state: the scope-plus-anchor picker and the system save
//! pipeline that writes a fetched CSV where the user confirms.

pub mod picker;
pub mod save;

use self::picker::ExportPicker;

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
}

impl ExportState {
    pub(crate) fn new(now_ms: i64) -> Self {
        Self {
            picker: ExportPicker::new(now_ms),
            last_dest: None,
            last_via_portal: false,
        }
    }
}
