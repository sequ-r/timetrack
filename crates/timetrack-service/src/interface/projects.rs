/* service/interface/projects.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Project creation, renaming/recolouring, archiving, and deletion.

use timetrack_core as core;
use timetrack_proto::{self as protocol, ProjectView, ServiceError};

use super::{EntryService, Rollback, snapshot_project};

impl EntryService {
    pub fn add_project(&self, name: &str) -> Result<ProjectView, ServiceError> {
        let p = self.mutate_in_place(|data, ids, _| {
            let prev_len = data.projects.len();
            let project = core::create_project(data, ids, name)?;
            let journal = core::Journal {
                projects: vec![project.clone()],
                ..Default::default()
            };
            Ok((project, journal, Rollback::TruncateProjects(prev_len)))
        })?;
        Ok(protocol::project_to_view(&p))
    }

    /// Rename a project, recolour it, or both.
    ///
    /// An empty `name` keeps the current name; `colour` -1 keeps the current
    /// colour, -2 clears it, otherwise the low 24 bits become the new
    /// `0xRRGGBB`. (The wire protocol retains these `-1`/`-2` sentinels from
    /// the original interface; the core function underneath takes real
    /// `Option`s.) Clearing arrived with the GUI recolour
    /// prompt (#104): an old service reads -2 as "keep", so a new client
    /// degrades to a no-op there rather than corrupting anything; other
    /// negatives keep, as every negative used to.
    pub fn update_project(
        &self,
        id: &str,
        name: &str,
        colour: i64,
    ) -> Result<ProjectView, ServiceError> {
        let name = if name.is_empty() { None } else { Some(name) };
        let colour = match colour {
            -2 => Some(None),
            c if c < 0 => None,
            c => Some(Some((c as u32) & 0x00FF_FFFF)),
        };
        self.update_project_in_place(id, |data| core::update_project(data, id, name, colour))
    }

    pub fn set_archived(&self, id: &str, archived: bool) -> Result<ProjectView, ServiceError> {
        self.update_project_in_place(id, |data| core::set_archived(data, id, archived))
    }

    pub fn delete_project(&self, id: &str) -> Result<(), ServiceError> {
        self.mutate_in_place(|data, _ids, _| {
            let prev = snapshot_project(data, id);
            let deleted = core::delete_project(data, id)?;
            let (idx, prev_project) = prev.expect("resolved by delete_project");
            let journal = core::Journal {
                removed_projects: vec![deleted.id],
                ..Default::default()
            };
            Ok(((), journal, Rollback::InsertProject(idx, prev_project)))
        })
    }
}
