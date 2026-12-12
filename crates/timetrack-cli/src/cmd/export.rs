/* cli/cmd/export.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Handlers for CSV export and import commands (`export`, `import`).

use crate::Command;
use crate::format::{
    emit, emit_raw, export_file_status, now_ms, parse_export_anchor, parse_export_scope,
    plan_import, snapshot_tz,
};
use anyhow::Result;
use timetrack_proto::{Client, EntryView};

/// Handle `export` and `import` commands.
pub(crate) fn handle(client: &Client, command: Command) -> Result<()> {
    match command {
        Command::Export {
            scope,
            at,
            from,
            to,
            out,
        } if from.is_some() || to.is_some() => {
            // A custom range (#133) is its own addressing scheme, like
            // the anchor was (ADR 0001): both days or neither, and never
            // combined with a week/month scope that it would contradict.
            let (Some(from_text), Some(to_text)) = (&from, &to) else {
                return Err(anyhow::anyhow!("a custom range needs both --from and --to"));
            };
            if scope != "all" || at.is_some() {
                return Err(anyhow::anyhow!(
                    "--from/--to cannot combine with --scope or --at"
                ));
            }
            let snap = client.snapshot()?;
            let tz = snapshot_tz(&snap)?;
            let from_ms = parse_export_anchor(from_text, &tz)?;
            let to_ms = parse_export_anchor(to_text, &tz)?;
            let csv = client.export_csv_range(from_ms, to_ms)?;
            match out {
                Some(path) => {
                    std::fs::write(&path, &csv)?;
                    let count = csv.lines().count().saturating_sub(1);
                    let basename = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.display().to_string());
                    emit(&format!(
                        "exported {count} entries ({}..{}) to {basename}",
                        timetrack_core::anchor_day_string(from_ms, &tz),
                        timetrack_core::anchor_day_string(to_ms, &tz)
                    ));
                }
                None => emit_raw(&csv),
            }
        }

        Command::Export { scope, at, out, .. } => {
            // Scope first, so a typo is refused before touching the bus.
            let parsed = parse_export_scope(&scope)?;
            // The file status needs the period id, which needs the snapshot
            // zone plus the anchor the CSV was fetched with. All time needs
            // no zone (its anchor is ignored); chosen scopes already fetch
            // the snapshot for the anchor; current scopes fetch it here only
            // when writing to a file.
            let (csv, period_id) = if parsed == timetrack_core::ExportScope::All {
                // All time ignores the anchor entirely: no parse, no warning,
                // so a stale `--at` never narrows a full export and old
                // services keep serving it over the old call.
                let csv = client.export_csv(&scope)?;
                (csv, parsed.period_id(0, &timetrack_core::Tz::utc()))
            } else if let Some(at_text) = at {
                // Chosen week/month: parse the day to an instant in the
                // snapshot zone, then use the anchored call. Against an old
                // service this answers unknown-method/interface, which the
                // proto sorts as a version refusal -- a version message,
                // never a wrong file (reuses the ticket-23 wording as-is).
                let snap = client.snapshot()?;
                let tz = snapshot_tz(&snap)?;
                let anchor_ms = parse_export_anchor(&at_text, &tz)?;
                let csv = client.export_csv_at(&scope, anchor_ms)?;
                (csv, parsed.period_id(anchor_ms, &tz))
            } else {
                // Current week/month: the old call, anchored at now by the
                // service, so old clients and old services keep working.
                let csv = client.export_csv(&scope)?;
                let period_id = match &out {
                    Some(_) => {
                        let snap = client.snapshot()?;
                        parsed.period_id(now_ms(), &snapshot_tz(&snap)?)
                    }
                    None => String::new(),
                };
                (csv, period_id)
            };
            match out {
                Some(path) => {
                    std::fs::write(&path, &csv)?;
                    emit(&export_file_status(&csv, parsed, &period_id, &path));
                }
                None => emit_raw(&csv),
            }
        }

        Command::Import { file, dry_run } => {
            let text = std::fs::read_to_string(&file)
                .map_err(|e| anyhow::anyhow!("could not read {}: {e}", file.display()))?;
            let snap = client.snapshot()?;
            let tz = snapshot_tz(&snap)?;
            let rows = timetrack_core::parse_export_csv(&text, &tz).map_err(anyhow::Error::new)?;
            let all_entries;
            let existing_entries: &[EntryView] = if snap.total_entries > snap.entries.len() {
                all_entries = client
                    .list_entries(None, 0, snap.total_entries.max(snap.entries.len()))?
                    .entries;
                &all_entries
            } else {
                &snap.entries
            };
            let plan = plan_import(&snap.projects, existing_entries, &rows);
            let mut notes_dropped = 0usize;
            if dry_run {
                emit(&format!(
                    "would import {} entries ({} skipped as already present, {} new project(s))",
                    plan.to_add.len(),
                    plan.skipped,
                    plan.new_projects.len()
                ));
            } else {
                // Project name (lowercased) -> id, seeded from the
                // snapshot and extended as missing projects are created.
                let mut by_name: std::collections::HashMap<String, String> = snap
                    .projects
                    .iter()
                    .map(|p| (p.name.to_lowercase(), p.id.clone()))
                    .collect();
                for name in &plan.new_projects {
                    let created = client.add_project(name)?;
                    by_name.insert(name.to_lowercase(), created.id);
                }
                for (project, row) in &plan.to_add {
                    let project_id = &by_name[&project.to_lowercase()];
                    let created =
                        client.add(project_id, &row.description, row.started_at, row.ended_at)?;
                    if let Some(note) = &row.note
                        && client.set_note(&created.id, Some(note)).is_err()
                    {
                        notes_dropped += 1;
                    }
                }
                emit(&format!(
                    "imported {} entries ({} skipped as already present, {} project(s) created)",
                    plan.to_add.len(),
                    plan.skipped,
                    plan.new_projects.len()
                ));
            }
            if notes_dropped > 0 {
                emit(
                    "note: {notes_dropped} note(s) could not be restored (notes need a socket-speaking service)",
                );
            }
        }

        other => unreachable!("non-export command routed to cmd::export::handle: {other:?}"),
    }
    Ok(())
}
