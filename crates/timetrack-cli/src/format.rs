/* cli/format.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Output formatters, terminal sanitization, resolution helpers, parsing, and
//! import planning for `timetrack-cli`.

use anyhow::Result;
use timetrack_proto::{Client, EntryView, ProjectView, Snapshot};

/// Write one stdout line, exiting quietly when the reader is gone.
///
/// `println!` panics on a closed pipe (`timetrack list | head -n 2`
/// exits 101), so stdout output goes through here instead: a
/// `BrokenPipe` means the reader left early and is exit 0, anything
/// else is still a panic.
pub(crate) fn emit(line: &str) {
    if let Err(e) = emit_to(&mut std::io::stdout().lock(), line) {
        if e.kind() == std::io::ErrorKind::BrokenPipe {
            std::process::exit(0);
        }
        panic!("failed writing to stdout: {e}");
    }
}

/// The writable half of [`emit`], split out so the error mapping is
/// testable without a real pipe.
pub(crate) fn emit_to(out: &mut dyn std::io::Write, line: &str) -> std::io::Result<()> {
    writeln!(out, "{line}")
}

/// [`emit`] without the trailing newline, for payloads (like CSV) where
/// the bytes must reach the reader verbatim.
pub(crate) fn emit_raw(text: &str) {
    if let Err(e) = emit_raw_to(&mut std::io::stdout().lock(), text) {
        if e.kind() == std::io::ErrorKind::BrokenPipe {
            std::process::exit(0);
        }
        panic!("failed writing to stdout: {e}");
    }
}

/// The writable half of [`emit_raw`], split out for the same reason as
/// [`emit_to`].
pub(crate) fn emit_raw_to(out: &mut dyn std::io::Write, text: &str) -> std::io::Result<()> {
    write!(out, "{text}")
}

/// At most this many skip reasons print per refresh, however many the
/// service sent; skipped totals stay exact on the summary line.
const MAX_PRINTED_SKIP_REASONS: usize = 10;

/// Longest one printed skip reason may be, in characters.
const MAX_PRINTED_REASON_CHARS: usize = 160;

/// The stdout lines for `timetrack refresh`: the tally line (unchanged
/// when nothing skips) followed by bounded, sanitized skip reasons (#211).
pub(crate) fn refresh_lines(tally: &timetrack_proto::RefreshView) -> Vec<String> {
    let mut extra = String::new();
    if tally.updated > 0 {
        extra.push_str(&format!(", {} updated", tally.updated));
    }
    if tally.withdrawn > 0 {
        extra.push_str(&format!(", {} withdrawn", tally.withdrawn));
    }
    let mut lines = vec![format!(
        "fetched {} item(s): {} new suggestion(s), {} skipped{}",
        tally.fetched, tally.inserted, tally.skipped, extra
    )];
    if tally.skipped > 0 && !tally.skip_reasons.is_empty() {
        let reasons: Vec<String> = tally
            .skip_reasons
            .iter()
            .filter_map(|r| clean_skip_reason(r))
            .take(MAX_PRINTED_SKIP_REASONS)
            .collect();
        let shown = reasons.len();
        for reason in reasons {
            lines.push(format!("  skipped: {reason}"));
        }
        let remaining = tally.skipped.saturating_sub(shown);
        if shown > 0 && remaining > 0 {
            lines.push(format!("  and {remaining} more skipped"));
        }
    }
    lines
}

fn clean_skip_reason(raw: &str) -> Option<String> {
    let clean = timetrack_core::sanitize_display(raw);
    let collapsed = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(MAX_PRINTED_REASON_CHARS).collect();
    Some(if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    })
}

/// A display copy of stored text for the terminal (#101): control
/// characters from a legacy or hand-edited store become spaces, so a stored
/// name can neither break the columns nor drive the terminal. Every line
/// that prints stored text goes through here.
pub(crate) fn disp(text: &str) -> String {
    timetrack_core::sanitize_display(text)
}

pub(crate) fn format_sync_status(s: &timetrack_proto::SyncStatusView) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(format!(
        "enabled:   {}",
        if s.enabled { "yes" } else { "no" }
    ));
    lines.push(format!("device id: {}", s.device_id));
    if let Some(ref folder) = s.folder {
        lines.push(format!("folder:    {}", disp(folder)));
    }
    if s.enabled || s.has_key {
        lines.push(format!(
            "sync key:  {}",
            if s.has_key { "stored" } else { "missing" }
        ));
    }
    lines.push(format!("watermark: merged_through={}", s.merged_through));
    if s.compacted_through > 0 {
        lines.push(format!("compacted: {}", s.compacted_through));
    }
    if let Some(ts) = s.last_sync_at {
        lines.push(format!("last sync: {ts}"));
    }
    if s.needs_repair {
        lines.push("warning:   needs repair (`timetrack sync repair`)".to_string());
    }
    if let Some(ref err) = s.last_error {
        lines.push(format!("error:     {}", disp(err)));
    }
    lines.push(format!("conflicts: {} unresolved", s.unresolved_conflicts));
    if s.peers.is_empty() {
        lines.push("peers:     none".to_string());
    } else {
        lines.push(format!("peers:     {}", s.peers.len()));
        for p in &s.peers {
            let short_dev: String = p.device_id.chars().take(8).collect();
            let mut flags = Vec::new();
            if p.quarantined {
                flags.push("quarantined");
            } else if p.stale {
                flags.push("stale");
            }
            let suffix = if flags.is_empty() {
                String::new()
            } else {
                format!(" [{}]", flags.join(", "))
            };
            lines.push(format!(
                "  {short_dev}  published={} merged={}{suffix}",
                p.last_published_at, p.last_merged_through
            ));
            if let Some(ref warn) = p.last_warning {
                lines.push(format!("    warning: {}", disp(warn)));
            }
        }
    }
    lines
}

pub(crate) fn format_sync_conflicts(rows: &[timetrack_proto::SyncConflictView]) -> Vec<String> {
    rows.iter()
        .map(|c| {
            let short_id: String = c.id.chars().take(8).collect();
            let state = if c.restored_at.is_some() {
                " [restored]"
            } else {
                ""
            };
            let short_loser: String = c.loser_device_id.chars().take(8).collect();
            let short_winner: String = c.winner_device_id.chars().take(8).collect();
            format!(
                "{short_id}{state}  {:<7}  {}  (lost @{}/{} to @{}/{})",
                c.kind,
                disp(&c.summary),
                c.loser_updated_at,
                short_loser,
                c.winner_updated_at,
                short_winner
            )
        })
        .collect()
}

pub(crate) fn print_status(s: &Snapshot) {
    emit(&format!(
        "this week:  {}  ({} entries)",
        timetrack_core::format_duration(s.week.total_ms),
        s.week.entry_count
    ));
    emit(&format!(
        "this month: {}",
        timetrack_core::format_duration(s.month.total_ms)
    ));
    emit(&format!(
        "all time:   {}",
        timetrack_core::format_duration(s.total_ms)
    ));
    if !s.over_24h_days.is_empty() {
        // Legal, but worth surfacing: it usually means a mistyped interval
        // rather than a genuinely enormous day (REQUIREMENTS §4).
        emit(&format!(
            "warning:    {} day(s) total more than 24h",
            s.over_24h_days.len()
        ));
    }
}

/// The entries a `--search` keeps (#131): description, project name, or
/// note containing the needle, case-insensitively.
#[cfg(test)]
pub(crate) fn filtered_entries<'a>(
    s: &'a Snapshot,
    search: Option<&str>,
) -> Vec<&'a timetrack_proto::EntryView> {
    let Some(needle) = search.map(|q| q.to_lowercase()) else {
        return s.entries.iter().collect();
    };
    let project_name = |id: &str| {
        s.projects
            .iter()
            .find(|p| p.id == id)
            .map_or("", |p| p.name.as_str())
    };
    s.entries
        .iter()
        .filter(|e| {
            e.description.to_lowercase().contains(&needle)
                || project_name(&e.project_id).to_lowercase().contains(&needle)
                || e.note
                    .as_deref()
                    .is_some_and(|n| n.to_lowercase().contains(&needle))
        })
        .collect()
}

pub(crate) fn print_list_entries(entries: &[EntryView], has_search: bool) {
    if entries.is_empty() {
        emit(if has_search {
            "no entries match"
        } else {
            "no entries yet"
        });
        return;
    }
    for e in entries {
        let marker = if e.source == timetrack_proto::EntrySource::QuickAdd {
            "+"
        } else {
            " "
        };
        emit(&format!(
            "{marker} {:>10}  {:<6}  {}",
            timetrack_core::format_duration(e.duration_ms()),
            e.id,
            disp(e.label())
        ));
    }
}

/// The `list --json` document (§18): entries in the wire's own field spellings.
pub(crate) fn list_entries_json(entries: &[EntryView]) -> String {
    serde_json::to_string(entries).expect("entry views are always serializable")
}

/// The `status --json` document (§18): the same totals `print_status`
/// shows, as one stable object a script can read -- week first, like the
/// human output and the GUI hero.
pub(crate) fn status_json(s: &Snapshot) -> String {
    serde_json::json!({
        "week": s.week,
        "month": s.month,
        "total_ms": s.total_ms,
        "over_24h_days": s.over_24h_days,
    })
    .to_string()
}

/// The `list --json` document (§18): at most `limit` entries, most
/// recent first, in the wire's own field spellings.
#[cfg(test)]
pub(crate) fn list_json(s: &Snapshot, limit: usize, search: Option<&str>) -> String {
    let entries: Vec<timetrack_proto::EntryView> = filtered_entries(s, search)
        .into_iter()
        .take(limit)
        .cloned()
        .collect();
    list_entries_json(&entries)
}

/// What an import would do (#132), decided purely over the existing
/// projects and entries so it is testable without a service: which
/// projects must be created (matched by name, case-insensitively),
/// which rows are new, and how many were skipped as already present —
/// where "present" is same project, same interval, same description,
/// and a row repeated inside the file counts once.
pub(crate) struct ImportPlan {
    pub(crate) new_projects: Vec<String>,
    pub(crate) to_add: Vec<(String, timetrack_core::ImportedEntry)>,
    pub(crate) skipped: usize,
}

pub(crate) fn plan_import(
    projects: &[ProjectView],
    entries: &[EntryView],
    rows: &[timetrack_core::ImportedEntry],
) -> ImportPlan {
    use std::collections::HashSet;
    let name_of = |id: &str| -> String {
        projects
            .iter()
            .find(|p| p.id == id)
            .map_or_else(|| id.to_lowercase(), |p| p.name.to_lowercase())
    };
    // The export's precision is whole seconds, so dedupe at whole
    // seconds on both sides: an entry re-imported from its own export
    // must be recognised even though its stored milliseconds were
    // never in the file.
    fn whole_seconds(ms: i64) -> i64 {
        ms.div_euclid(1_000) * 1_000
    }
    let mut present: HashSet<(String, i64, i64, String)> = entries
        .iter()
        .map(|e| {
            (
                name_of(&e.project_id),
                whole_seconds(e.started_at),
                whole_seconds(e.ended_at),
                e.description.clone(),
            )
        })
        .collect();
    let known: HashSet<String> = projects.iter().map(|p| p.name.to_lowercase()).collect();
    let mut new_projects: Vec<String> = Vec::new();
    let mut to_add = Vec::new();
    let mut skipped = 0;
    for row in rows {
        let key = (
            row.project.to_lowercase(),
            whole_seconds(row.started_at),
            whole_seconds(row.ended_at),
            row.description.clone(),
        );
        if !present.insert(key) {
            skipped += 1;
            continue;
        }
        if !known.contains(&row.project.to_lowercase())
            && !new_projects
                .iter()
                .any(|n: &String| n.to_lowercase() == row.project.to_lowercase())
        {
            new_projects.push(row.project.clone());
        }
        to_add.push((row.project.clone(), row.clone()));
    }
    ImportPlan {
        new_projects,
        to_add,
        skipped,
    }
}

/// Resolve an entry argument against a slice of entries.
///
/// An exact id wins, then a unique id prefix (ADR 0018); anything else
/// refuses in the service's own words, so scripts match one string
/// either side.
pub(crate) fn find_entry_in<'a>(entries: &'a [EntryView], wanted: &str) -> Result<&'a EntryView> {
    match timetrack_core::resolve_id_prefix(wanted, entries.iter().map(|e| e.id.as_str())) {
        timetrack_core::IdResolution::Resolved(id) => {
            Ok(entries.iter().find(|e| e.id == id).expect("resolved above"))
        }
        timetrack_core::IdResolution::Unknown => Err(anyhow::Error::new(
            timetrack_core::RuleError::UnknownEntry(wanted.to_string()),
        )),
        timetrack_core::IdResolution::Ambiguous => Err(anyhow::Error::new(
            timetrack_core::RuleError::AmbiguousEntry(wanted.to_string()),
        )),
    }
}

/// Resolve an entry argument to a snapshot entry.
pub(crate) fn find_entry<'a>(snap: &'a Snapshot, wanted: &str) -> Result<&'a EntryView> {
    find_entry_in(&snap.entries, wanted)
}

/// Resolve an entry argument against `snap.entries`, falling back to
/// `ListEntries` across the full store when `snap.entries` is bounded
/// and `wanted` is not an exact match in `snap.entries` (so normal stores
/// and exact ids incur zero extra round-trips while older entries and
/// cross-page prefix ambiguity resolve accurately).
pub(crate) fn resolve_entry(
    client: &Client,
    snap: &Snapshot,
    all_entries: &mut Option<Vec<EntryView>>,
    wanted: &str,
) -> Result<EntryView> {
    if snap.total_entries <= snap.entries.len() {
        return find_entry(snap, wanted).cloned();
    }
    if let Some(exact) = snap.entries.iter().find(|e| e.id == wanted) {
        return Ok(exact.clone());
    }
    let entries = match all_entries {
        Some(cached) => cached.as_slice(),
        None => {
            let page = client.list_entries(None, 0, snap.total_entries)?;
            all_entries.insert(page.entries).as_slice()
        }
    };
    find_entry_in(entries, wanted).cloned()
}

/// Resolve a project argument to a snapshot entry, for rename/recolour.
///
/// Unlike `pick_project` this matches archived projects too: renaming one
/// is harmless, and refusing would strand the numbered placeholders this
/// replaced. Matches the id first, then the name case-insensitively,
/// then a unique id prefix (ADR 0018). The caller sends the resolved id
/// onward.
pub(crate) fn find_project<'a>(snap: &'a Snapshot, wanted: &str) -> Result<&'a ProjectView> {
    if let Some(found) = snap.projects.iter().find(|p| p.id == wanted).or_else(|| {
        snap.projects
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(wanted))
    }) {
        return Ok(found);
    }
    match timetrack_core::resolve_id_prefix(wanted, snap.projects.iter().map(|p| p.id.as_str())) {
        // Exact was checked above, so a resolution here is a unique prefix.
        timetrack_core::IdResolution::Resolved(id) => Ok(snap
            .projects
            .iter()
            .find(|p| p.id == id)
            .expect("resolved above")),
        timetrack_core::IdResolution::Unknown => Err(anyhow::Error::new(
            timetrack_core::RuleError::UnknownProject(wanted.to_string()),
        )),
        timetrack_core::IdResolution::Ambiguous => Err(anyhow::Error::new(
            timetrack_core::RuleError::AmbiguousProject(wanted.to_string()),
        )),
    }
}

/// Resolve an external source argument to its `SourceView`: exact id wins,
/// then a unique id prefix (ADR 0018, #172).
pub(crate) fn find_source<'a>(
    sources: &'a [timetrack_proto::SourceView],
    wanted: &str,
) -> Result<&'a timetrack_proto::SourceView> {
    match timetrack_core::resolve_id_prefix(wanted, sources.iter().map(|s| s.id.as_str())) {
        timetrack_core::IdResolution::Resolved(id) => {
            Ok(sources.iter().find(|s| s.id == id).expect("resolved above"))
        }
        timetrack_core::IdResolution::Unknown => Err(anyhow::Error::new(
            timetrack_core::RuleError::UnknownSource(wanted.to_string()),
        )),
        timetrack_core::IdResolution::Ambiguous => Err(anyhow::Error::new(
            timetrack_core::RuleError::AmbiguousSource(wanted.to_string()),
        )),
    }
}

/// Parse an `RRGGBB` colour like `2ea043` (leading `#` allowed).
///
/// The spelling lives in the core, shared with the GUI's recolour prompt
/// (#104); this wrapper only re-types the error for anyhow. The wording is
/// unchanged from when the parse lived here.
pub(crate) fn parse_colour(text: &str) -> Result<u32> {
    timetrack_core::parse_colour(text).map_err(anyhow::Error::new)
}

/// Resolve a project argument to an id, defaulting to the first active one.
///
/// Matches the id, then (case-insensitively) the name, then a unique id
/// prefix among active projects (ADR 0018): `timetrack quick -p Work`
/// works the same as `-p` with the id, since ids are what every other
/// command prints back. Only active projects are candidates throughout.
pub(crate) fn pick_project(snap: &Snapshot, requested: Option<&str>) -> Result<String> {
    let active: Vec<&ProjectView> = snap.projects.iter().filter(|p| !p.archived).collect();
    match requested {
        Some(want) => {
            if let Some(found) = active
                .iter()
                .find(|p| p.id == want)
                .or_else(|| active.iter().find(|p| p.name.eq_ignore_ascii_case(want)))
            {
                return Ok(found.id.clone());
            }
            match timetrack_core::resolve_id_prefix(want, active.iter().map(|p| p.id.as_str())) {
                // Exact was checked above, so this is a unique prefix.
                timetrack_core::IdResolution::Resolved(id) => Ok(id.to_string()),
                timetrack_core::IdResolution::Ambiguous => Err(anyhow::Error::new(
                    timetrack_core::RuleError::AmbiguousProject(want.to_string()),
                )),
                timetrack_core::IdResolution::Unknown => {
                    let names: Vec<&str> = active.iter().map(|p| p.name.as_str()).collect();
                    Err(anyhow::anyhow!(
                        "no active project named '{want}'. Active: {names:?}"
                    ))
                }
            }
        }
        None => active.first().map(|p| p.id.clone()).ok_or_else(|| {
            anyhow::anyhow!("no projects yet. Create one with:  timetrack project \"Work\"")
        }),
    }
}

/// The current time, in milliseconds since the epoch.
pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Parse a moment given on the command line, in milliseconds since the epoch.
///
/// Two forms, because they cover the two things a person actually means:
///
/// - `-90` -- minutes relative to now, so `-90` is 90 minutes ago
/// - `09:30` -- today at that wall-clock time, in local time
///
/// `tz` is the service's zone from the snapshot: `HH:MM` has to anchor on
/// local midnight, not UTC midnight, or entries land hours out for anyone
/// east or west of Greenwich. The zone resolves per instant, so days either
/// side of a DST transition still anchor correctly.
///
/// A leading `-` is deliberately allowed through clap (`allow_hyphen_values`)
/// because `-90` is a perfectly ordinary thing to type for "90 minutes ago".
///
/// The spellings live in `timetrack_core::parse_moment` so the CLI and the
/// GUI cannot disagree; this is a thin wrapper that supplies the clock.
pub(crate) fn parse_when(text: &str, what: &str, tz: &timetrack_core::Tz) -> Result<i64> {
    timetrack_core::parse_moment(text, what, now_ms(), tz).map_err(|e| anyhow::anyhow!("{e}"))
}

/// Parse an export scope, refusing unknown spellings with the service's own
/// sentence so scripts match one string either side of the bus.
pub(crate) fn parse_export_scope(scope: &str) -> Result<timetrack_core::ExportScope> {
    timetrack_core::ExportScope::parse(scope)
        .ok_or_else(|| anyhow::anyhow!("unknown export scope '{scope}' (use week, month or all)"))
}

/// Parse an export anchor (`--at`) to an instant, in the snapshot zone.
///
/// The calendar-day spelling (`YYYY-MM-DD`, resolving to local midday so
/// midnight/DST edges cannot shift it) goes through the export-only
/// [`timetrack_core::parse_anchor_day`]; the existing moment spellings go
/// through [`timetrack_core::parse_moment`]. Days never reach the moment
/// parser, so `add -S` keeps refusing them while `--at` accepts both.
pub(crate) fn parse_export_anchor(text: &str, tz: &timetrack_core::Tz) -> Result<i64> {
    if let Ok(anchor) = timetrack_core::parse_anchor_day(text, "at", tz) {
        return Ok(anchor);
    }
    match timetrack_core::parse_moment(text, "at", now_ms(), tz) {
        Ok(at) => Ok(at),
        Err(moment_err) => {
            // Both spellings failed: a day-shaped value must report the day
            // error (naming the value as a day), anything else the moment
            // error. Relative moments like `-90` never reach here — they
            // succeed via `parse_moment` above.
            let trimmed = text.trim();
            if trimmed.contains('-') || trimmed.contains('/') {
                timetrack_core::parse_anchor_day(text, "at", tz).map_err(|e| anyhow::anyhow!("{e}"))
            } else {
                Err(anyhow::anyhow!("{moment_err}"))
            }
        }
    }
}

/// Status line after a `--out` save: entry count, scope, period and file.
///
/// Counts the CSV rows minus the header and reuses the shared core wording,
/// so the CLI and the GUI report the same sentence for the same file.
pub(crate) fn export_file_status(
    csv: &str,
    scope: timetrack_core::ExportScope,
    period_id: &str,
    path: &std::path::Path,
) -> String {
    let count = csv.lines().count().saturating_sub(1);
    let basename = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    timetrack_core::format_export_status(count, scope, period_id, &basename)
}

/// The service's zone, from the snapshot's name, strictly (#102).
///
/// The CLI never reads its own `TZ`: the service is the zone authority,
/// and a snapshot without a usable name (an older service) is an error
/// the user sees, never a fixed-offset guess that could bucket a typed
/// time differently from the service's totals.
pub(crate) fn snapshot_tz(snap: &Snapshot) -> Result<timetrack_core::Tz> {
    timetrack_core::Tz::from_snapshot(&snap.tz).map_err(anyhow::Error::new)
}

/// Whether a typed merge confirmation counts as "yes".
///
/// Split out so the actual prompt stays a thin reader: `y`/`yes` in any
/// case confirms, everything else (including empty) cancels.
pub(crate) fn confirmed(line: &str) -> bool {
    matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// The non-terminal half of the merge confirmation: the first stdin line
/// when piped (`echo y | timetrack merge …`), so scripts can confirm
/// without `--yes`. An empty pipe (EOF) refuses like any other non-yes.
pub(crate) fn read_piped_confirmation(reader: &mut dyn std::io::BufRead) -> Result<bool> {
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|e| anyhow::anyhow!("could not read confirmation: {e}"))?;
    Ok(confirmed(&line))
}

/// Parse a duration like `90m`, `1h30m` or `45s`, in milliseconds.
///
/// Shared with the GUI via `timetrack_core::parse_duration`; see above.
pub(crate) fn parse_duration(text: &str) -> Result<i64> {
    timetrack_core::parse_duration(text).map_err(|e| anyhow::anyhow!("{e}"))
}
