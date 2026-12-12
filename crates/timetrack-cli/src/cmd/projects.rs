/* cli/cmd/projects.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Handlers and helpers for project commands (`project`, `rename`,
//! `recolour`, `archive`, `unarchive`, `delete-project`).

use crate::Command;
use crate::format::{disp, emit, find_project, parse_colour};
use anyhow::Result;
use timetrack_proto::Client;

/// Refuse names the service would reject, preserving the core rule for both
/// project creation and rename before sending the mutation over D-Bus.
pub(crate) fn validate_project_name(name: &str) -> Result<()> {
    if name.trim().is_empty() {
        return Err(anyhow::Error::new(
            timetrack_core::RuleError::BlankProjectName,
        ));
    }
    Ok(())
}

/// Handle project creation, edit, archival, and deletion commands.
pub(crate) fn handle(client: &Client, command: Command) -> Result<()> {
    match command {
        Command::Project { name } => {
            validate_project_name(&name)?;
            let p = client.add_project(&name)?;
            emit(&format!("created project {} ({})", disp(&p.name), p.id));
        }

        Command::Rename { id, name } => {
            // At the D-Bus level an empty name means "keep", so passing blank
            // through would silently succeed as a no-op.
            validate_project_name(&name)?;
            let snap = client.snapshot()?;
            let existing = find_project(&snap, &id)?;
            let old = existing.name.clone();
            let p = client.update_project(&existing.id, &name, -1)?;
            emit(&format!(
                "renamed {} to {} ({})",
                disp(&old),
                disp(&p.name),
                p.id
            ));
        }

        Command::Recolour { id, colour } => {
            let snap = client.snapshot()?;
            let existing = find_project(&snap, &id)?;
            let value = parse_colour(&colour)?;
            let p = client.update_project(&existing.id, "", value as i64)?;
            emit(&format!(
                "recoloured {} ({}) to #{value:06x}",
                disp(&p.name),
                p.id
            ));
        }

        Command::Archive { id } => {
            let snap = client.snapshot()?;
            let existing = find_project(&snap, &id)?;
            let p = client.set_archived(&existing.id, true)?;
            emit(&format!(
                "archived {} ({}) -- its entries stay in historical totals",
                disp(&p.name),
                p.id
            ));
        }

        Command::Unarchive { id } => {
            let snap = client.snapshot()?;
            let existing = find_project(&snap, &id)?;
            let p = client.set_archived(&existing.id, false)?;
            emit(&format!("unarchived {} ({})", disp(&p.name), p.id));
        }

        Command::DeleteProject { id } => {
            // Resolved by id, by name, or by id prefix, like rename and
            // recolour, so `timetrack delete-project Work` works as well
            // as the id.
            let snap = client.snapshot()?;
            let existing = find_project(&snap, &id)?;
            // The service owns the rules: a project that still has entries
            // cannot be deleted, and neither can the last project. Its
            // refusals reach the CLI in the core's own words.
            client.delete_project(&existing.id)?;
            emit(&format!(
                "deleted project {} ({})",
                disp(&existing.name),
                existing.id
            ));
        }

        other => unreachable!("non-project command routed to cmd::projects::handle: {other:?}"),
    }
    Ok(())
}
