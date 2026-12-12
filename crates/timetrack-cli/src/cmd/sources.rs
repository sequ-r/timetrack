/* cli/cmd/sources.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Handlers and helpers for external-source and suggestion commands
//! (`source-add`, `source-update`, `sources`, `source-discover`, `refresh`,
//! `suggestions`, `confirm`, `dismiss`, `source-set-credential`,
//! `source-remove-credential`, `source-remove`).

use crate::Command;
use crate::format::{disp, emit, find_project, find_source, snapshot_tz};
use anyhow::Result;
use std::io::IsTerminal;
use timetrack_proto::Client;

/// Whether a locator carries `user@` in its authority (#149): the
/// same rule the service's `split_userinfo` applies, minus the
/// password refusal (a registered locator cannot hold one). Only the
/// CLI's early "--username needed" check; the service re-resolves
/// authoritatively, including percent-decoding.
pub(crate) fn locator_has_userinfo(locator: &str) -> bool {
    let Some((_, rest)) = locator.split_once("://") else {
        return false;
    };
    let Some(at) = rest.rfind('@') else {
        return false;
    };
    if rest.find('/').is_some_and(|slash| slash < at) {
        return false;
    }
    !rest[..at].contains(':')
}

/// Read a source credential's secret (#149): an un-echoed prompt on a
/// terminal, the first stdin line when piped (`printf %s "$PASS" |
/// timetrack source-set-credential …`). Never an argument, so the
/// secret never appears in argv, shell history, or process listings.
pub(crate) fn read_credential_secret() -> Result<String> {
    if std::io::stdin().is_terminal() {
        rpassword::prompt_password("password: ")
            .map_err(|e| anyhow::anyhow!("could not read the password: {e}"))
            .and_then(|secret| {
                if secret.is_empty() {
                    Err(anyhow::anyhow!("the credential is empty"))
                } else {
                    Ok(secret)
                }
            })
    } else {
        read_piped_secret(&mut std::io::stdin().lock())
    }
}

/// The piped half of [`read_credential_secret`], split out so the
/// line handling is testable without a terminal: the first line,
/// newlines trimmed, nothing else touched (a password's own spaces
/// are significant).
pub(crate) fn read_piped_secret(reader: &mut dyn std::io::BufRead) -> Result<String> {
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|e| anyhow::anyhow!("could not read the secret from stdin: {e}"))?;
    let secret = line.trim_end_matches(['\r', '\n']).to_string();
    if secret.is_empty() {
        return Err(anyhow::anyhow!(
            "no secret on stdin; pipe one or run on a terminal for the prompt"
        ));
    }
    Ok(secret)
}

/// Handle external source and suggestion commands.
pub(crate) fn handle(client: &Client, command: Command) -> Result<()> {
    match command {
        Command::SourceAdd {
            locator,
            kind,
            project,
            label,
        } => {
            let inferred = if locator.starts_with("http://") || locator.starts_with("https://") {
                "ics_url"
            } else {
                "ics_file"
            };
            let kind = kind.as_deref().unwrap_or(inferred);
            let project_id = match &project {
                Some(wanted) => {
                    let snap = client.snapshot()?;
                    Some(find_project(&snap, wanted)?.id.clone())
                }
                None => None,
            };
            let src = client.add_source(kind, &locator, project_id.as_deref(), &label)?;
            emit(&format!(
                "added source {} ({}) {}",
                disp(&src.label),
                src.kind,
                src.id
            ));
        }

        Command::SourceUpdate {
            id,
            kind,
            locator,
            project,
            clear_project,
            label,
        } => {
            // Full-replace on the wire: read the current state, apply
            // the flags, send it all back. Omitted flags keep their
            // values, so a label-only edit is one flag.
            let sources = client.sources()?;
            let current = find_source(&sources, &id)?;
            let project_id = if clear_project {
                None
            } else {
                match &project {
                    Some(wanted) => {
                        let snap = client.snapshot()?;
                        Some(find_project(&snap, wanted)?.id.clone())
                    }
                    None => current.project_id.clone(),
                }
            };
            let updated = client.update_source(
                &current.id,
                kind.as_deref().unwrap_or(&current.kind),
                locator.as_deref().unwrap_or(&current.locator),
                project_id.as_deref(),
                label.as_deref().unwrap_or(&current.label),
            )?;
            emit(&format!(
                "updated source {} ({}) {}",
                disp(&updated.label),
                updated.kind,
                updated.id
            ));
        }

        Command::Sources => {
            let sources = client.sources()?;
            if sources.is_empty() {
                emit("no external sources yet (add one with: timetrack source-add <file.ics>)");
            }
            for s in sources {
                // The credential state, never the secret: who the stored
                // login authenticates as, if one is stored.
                let credential = match (s.has_credential, &s.username) {
                    (true, Some(user)) => format!("  [credential: {}]", disp(user)),
                    (true, None) => "  [credential]".to_string(),
                    (false, _) => String::new(),
                };
                emit(&format!(
                    "{}  {:<8}  {}  {}{}",
                    s.id,
                    s.kind,
                    disp(&s.label),
                    disp(&s.locator),
                    credential
                ));
            }
        }

        Command::SourceDiscover {
            endpoint,
            source,
            json,
        } => {
            let found = client.discover_caldav(&endpoint, source.as_deref())?;
            if json {
                emit(
                    &serde_json::to_string(&found)
                        .expect("collection views are always serializable"),
                );
            } else if found.is_empty() {
                emit(&format!("no calendar collections found at {endpoint}"));
            } else {
                for c in &found {
                    emit(&format!(
                        "{}  [{}]  {}",
                        disp(&c.display_name),
                        c.components.join(", "),
                        disp(&c.url)
                    ));
                }
                emit("register one with: timetrack source-add --kind caldav <url>");
            }
        }

        Command::Refresh { id } => {
            let tally = client.refresh_source(id.as_deref())?;
            // CalDAV refreshes (#151) also update and withdraw; the
            // suffix stays silent at zero so `.ics` output is unchanged.
            let mut extra = String::new();
            if tally.updated > 0 {
                extra.push_str(&format!(", {} updated", tally.updated));
            }
            if tally.withdrawn > 0 {
                extra.push_str(&format!(", {} withdrawn", tally.withdrawn));
            }
            emit(&format!(
                "fetched {} item(s): {} new suggestion(s), {} skipped{}",
                tally.fetched, tally.inserted, tally.skipped, extra
            ));
        }

        Command::Suggestions { json } => {
            let suggestions = client.suggestions()?;
            if json {
                emit(
                    &serde_json::to_string(&suggestions)
                        .expect("suggestion views are always serializable"),
                );
            } else if suggestions.is_empty() {
                emit("no pending suggestions (try: timetrack refresh)");
            } else {
                let snap = client.snapshot()?;
                let tz = snapshot_tz(&snap)?;
                for s in suggestions {
                    emit(&format!(
                        "{}  {}  {:>10}  {}",
                        s.id,
                        timetrack_core::format_local_iso8601(s.started_at, &tz),
                        timetrack_core::format_duration(s.ended_at - s.started_at),
                        disp(&s.title)
                    ));
                }
            }
        }

        Command::Confirm { id, project } => {
            let project_id = match &project {
                Some(wanted) => {
                    let snap = client.snapshot()?;
                    Some(find_project(&snap, wanted)?.id.clone())
                }
                None => None,
            };
            let e = client.confirm_suggestion(&id, project_id.as_deref())?;
            emit(&format!(
                "confirmed {} ({})",
                timetrack_core::format_duration(e.duration_ms()),
                e.id
            ));
        }

        Command::Dismiss { id } => {
            client.dismiss_suggestion(&id)?;
            emit(&format!("dismissed {id}"));
        }

        Command::SourceSetCredential { id, username } => {
            let sources = client.sources()?;
            let src = find_source(&sources, &id)?;
            let username = username.unwrap_or_default();
            // Fail before prompting: no point reading a secret the
            // service would refuse for want of a username. The service
            // re-resolves authoritatively (including percent-decoding).
            if username.trim().is_empty() && !locator_has_userinfo(&src.locator) {
                anyhow::bail!("source '{}' names no user; pass --username <name>", src.id);
            }
            let secret = read_credential_secret()?;
            let updated = client.set_source_credential(&src.id, &username, &secret)?;
            emit(&format!(
                "stored a credential for {} on source {} ({})",
                disp(updated.username.as_deref().unwrap_or_default()),
                disp(&updated.label),
                updated.id
            ));
        }

        Command::SourceRemoveCredential { id } => {
            let updated = client.remove_source_credential(&id)?;
            emit(&format!(
                "removed the credential from source {} ({})",
                disp(&updated.label),
                updated.id
            ));
        }

        Command::SourceRemove { id } => {
            let sources = client.sources()?;
            let src = find_source(&sources, &id)?;
            let label = disp(&src.label);
            let resolved_id = src.id.clone();
            client.remove_source(&resolved_id)?;
            emit(&format!("removed source {label} ({resolved_id})"));
        }

        other => unreachable!("non-source command routed to cmd::sources::handle: {other:?}"),
    }
    Ok(())
}
