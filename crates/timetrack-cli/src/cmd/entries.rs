/* cli/cmd/entries.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Handlers and helpers for entry commands (`add`, `duration`, `past`,
//! `quick`, `shorten`, `undo`, `delete`, `set-text`, `set-project`,
//! `split`, `merge`).

use crate::Command;
use crate::format::{
    confirmed, disp, emit, find_project, now_ms, parse_duration, parse_when, pick_project,
    read_piped_confirmation, resolve_entry, snapshot_tz,
};
use anyhow::Result;
use std::io::IsTerminal;
use timetrack_proto::Client;

/// Refuse a `shorten` that moves nothing: with neither endpoint the
/// command used to exit 0 having changed nothing. Split out so the
/// refusal is testable without a service.
pub(crate) fn check_shorten_args(start: &Option<String>, end: &Option<String>) -> Result<()> {
    if start.is_none() && end.is_none() {
        anyhow::bail!("shorten needs a new start (--start/-S) or end (--end/-E)");
    }
    Ok(())
}

/// Refuse a `merge` that cannot merge: the service's arity refusal names
/// a `<need two entries>` sentinel id, so check up front in the CLI's own
/// words. Split out so the refusal is testable without a service.
pub(crate) fn check_merge_ids(ids: &[String]) -> Result<()> {
    if ids.len() < 2 {
        anyhow::bail!("merge: need two entries at least (got {})", ids.len());
    }
    Ok(())
}

/// What `--notify` announces after a quick add (#105): the confirmation
/// a launcher action or keyboard shortcut has no stdout for. The project
/// is named because the default (first active project) is exactly what a
/// user firing a blind shortcut cannot otherwise see was chosen.
pub(crate) fn quick_add_notification(
    project_name: &str,
    duration_ms: i64,
    id: &str,
) -> (String, String) {
    (
        format!(
            "Added {} to {}",
            timetrack_core::format_compact(duration_ms),
            project_name
        ),
        format!("Undo with: timetrack undo {id}"),
    )
}

/// The quick-add bucket for `minutes`, in milliseconds.
///
/// Checked (#98): the multiplication used to run before the bucket
/// whitelist, so a huge typed value overflowed — a panic in debug, a wrap
/// that could land on a real bucket in release. Split out so the refusal is
/// testable without a service.
pub(crate) fn quick_add_ms(minutes: i64) -> Option<i64> {
    minutes
        .checked_mul(60_000)
        .filter(|ms| timetrack_core::QUICK_ADD_MS.contains(ms))
}

/// Handle entry creation, edit, split, merge, and removal commands.
pub(crate) fn handle(client: &Client, command: Command) -> Result<()> {
    match command {
        Command::Add {
            project,
            description,
            start,
            end,
        } => {
            let snap = client.snapshot()?;
            let project = pick_project(&snap, project.as_deref())?;
            let tz = snapshot_tz(&snap)?;
            let start_ms = parse_when(&start, "start", &tz)?;
            let end_ms = parse_when(&end, "end", &tz)?;
            let e = client.add(&project, &description, start_ms, end_ms)?;
            emit(&format!(
                "added {} ({})",
                timetrack_core::format_duration(e.duration_ms()),
                e.id
            ));
        }

        Command::Duration {
            project,
            description,
            for_,
        } => {
            let snap = client.snapshot()?;
            let project = pick_project(&snap, project.as_deref())?;
            let ms = parse_duration(&for_)?;
            let e = client.add_duration(&project, &description, ms)?;
            emit(&format!(
                "added {} ending now ({})",
                timetrack_core::format_duration(e.duration_ms()),
                e.id
            ));
        }

        Command::Past {
            project,
            description,
            for_,
            ended,
        } => {
            let snap = client.snapshot()?;
            let project = pick_project(&snap, project.as_deref())?;
            let ms = parse_duration(&for_)?;
            let tz = snapshot_tz(&snap)?;
            let end_ms = parse_when(&ended, "ended", &tz)?;
            let e = client.add_duration_ending(&project, &description, ms, end_ms)?;
            emit(&format!(
                "added {} ending {}ms before now ({})",
                timetrack_core::format_duration(e.duration_ms()),
                // Display only; saturating so an extreme typed end cannot
                // panic the confirmation line (#98).
                now_ms().saturating_sub(end_ms),
                e.id
            ));
        }

        Command::Quick {
            project,
            minutes,
            notify,
        } => {
            let snap = client.snapshot()?;
            let project = pick_project(&snap, project.as_deref())?;
            let ms = quick_add_ms(minutes).ok_or_else(|| {
                anyhow::anyhow!(
                    "quick add takes one of {:?} minutes",
                    timetrack_core::QUICK_ADD_MS
                        .iter()
                        .map(|m| m / 60_000)
                        .collect::<Vec<_>>()
                )
            })?;
            let e = client.quick_add(&project, ms)?;
            emit(&format!(
                "added {} ({}) -- undo with: timetrack undo {}",
                timetrack_core::format_duration(e.duration_ms()),
                e.id,
                e.id
            ));
            if notify {
                // Best effort (#105): the time is recorded either way, so
                // a missing notification daemon is a note on stderr, not
                // a failed quick-add.
                let project_name = snap
                    .projects
                    .iter()
                    .find(|p| p.id == project)
                    .map(|p| disp(&p.name))
                    .unwrap_or_else(|| project.clone());
                let (summary, body) = quick_add_notification(&project_name, e.duration_ms(), &e.id);
                if let Err(err) = timetrack_proto::desktop_notify(&summary, &body) {
                    eprintln!("could not show a notification: {err}");
                }
            }
        }

        Command::Shorten { id, start, end } => {
            // Unspecified endpoints are left alone, so `shorten e2 -E 30m`
            // moves only the end and the entry is kept.
            check_shorten_args(&start, &end)?;
            let snap = client.snapshot()?;
            let existing = resolve_entry(client, &snap, &mut None, &id)?;
            let tz = snapshot_tz(&snap)?;
            let start_ms = match &start {
                Some(s) => parse_when(s, "start", &tz)?,
                None => existing.started_at,
            };
            let end_ms = match &end {
                Some(s) => parse_when(s, "end", &tz)?,
                None => existing.ended_at,
            };
            let e = client.set_times(&existing.id, start_ms, end_ms)?;
            emit(&format!(
                "shortened to {} (the entry is still there: {})",
                timetrack_core::format_duration(e.duration_ms()),
                e.id
            ));
        }

        Command::Undo { id } => {
            let snap = client.snapshot()?;
            let existing = resolve_entry(client, &snap, &mut None, &id)?;
            client.undo_quick_add(&existing.id)?;
            emit(&format!("undid quick add: {}", existing.id));
        }

        Command::Delete { id } => {
            let snap = client.snapshot()?;
            let existing = resolve_entry(client, &snap, &mut None, &id)?;
            client.delete_entry(&existing.id)?;
            emit(&format!("deleted: {}", existing.id));
        }

        Command::SetText { id, text } => {
            let snap = client.snapshot()?;
            let existing = resolve_entry(client, &snap, &mut None, &id)?;
            let e = client.set_text(&existing.id, &text)?;
            emit(&format!(
                "set text on {} to \"{}\"",
                e.id,
                disp(&e.description)
            ));
        }

        Command::SetProject { id, project } => {
            let snap = client.snapshot()?;
            let existing = resolve_entry(client, &snap, &mut None, &id)?;
            let target = find_project(&snap, &project)?;
            let e = client.set_project(&existing.id, &target.id)?;
            emit(&format!(
                "moved {} to {} ({})",
                e.id,
                disp(&target.name),
                target.id
            ));
        }

        Command::Split { id, at } => {
            let snap = client.snapshot()?;
            let existing = resolve_entry(client, &snap, &mut None, &id)?;
            let tz = snapshot_tz(&snap)?;
            let at_ms = parse_when(&at, "at", &tz)?;
            if at_ms <= existing.started_at || at_ms >= existing.ended_at {
                anyhow::bail!("split point is outside entry '{id}'");
            }
            let (a, b) = client.split(&existing.id, at_ms)?;
            emit(&format!(
                "split into ({}) {} and ({}) {}",
                a.id,
                timetrack_core::format_duration(a.duration_ms()),
                b.id,
                timetrack_core::format_duration(b.duration_ms()),
            ));
        }

        Command::Merge { ids, yes } => {
            check_merge_ids(&ids)?;
            let snap = client.snapshot()?;
            let mut all_entries = None;
            let mut found = Vec::with_capacity(ids.len());
            for id in &ids {
                found.push(resolve_entry(client, &snap, &mut all_entries, id)?);
            }
            // Preview from the snapshot/store so the confirmation states how
            // the total changes; the service re-validates on execute.
            let intervals: Vec<(i64, i64)> =
                found.iter().map(|e| (e.started_at, e.ended_at)).collect();
            let delta =
                timetrack_core::format_merge_delta(timetrack_core::merge_shrink_ms(&intervals));
            let project = snap
                .projects
                .iter()
                .find(|p| p.id == found[0].project_id)
                .map(|p| disp(&p.name))
                .unwrap_or_else(|| found[0].project_id.clone());
            if !yes {
                if std::io::stdin().is_terminal() {
                    eprint!(
                        "Merge {} entries on {project}? {delta}. Confirm? [y/N] ",
                        ids.len()
                    );
                    use std::io::BufRead;
                    let stdin = std::io::stdin();
                    let mut line = String::new();
                    stdin.lock().read_line(&mut line)?;
                    if !confirmed(&line) {
                        emit("merge cancelled");
                        return Ok(());
                    }
                } else if !read_piped_confirmation(&mut std::io::stdin().lock())? {
                    anyhow::bail!("merge needs confirmation ({delta}); re-run with --yes");
                }
            }
            let resolved: Vec<String> = found.iter().map(|e| e.id.clone()).collect();
            let merged = client.merge(&resolved)?;
            emit(&format!(
                "merged {} entries into ({}) {} ({delta})",
                ids.len(),
                merged.id,
                timetrack_core::format_duration(merged.duration_ms()),
            ));
        }

        other => unreachable!("non-entry command routed to cmd::entries::handle: {other:?}"),
    }
    Ok(())
}
