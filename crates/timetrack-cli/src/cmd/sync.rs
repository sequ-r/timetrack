/* cli/cmd/sync.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Handler and helpers for encrypted per-device folder sync commands (`sync ...`).

use crate::SyncCommand;
use crate::format::{disp, emit, format_sync_conflicts, format_sync_status};
use anyhow::Result;
use std::io::IsTerminal;
use timetrack_proto::Client;

pub(crate) fn read_pairing_code() -> Result<String> {
    if std::io::stdin().is_terminal() {
        rpassword::prompt_password("pairing code: ")
            .map_err(|e| anyhow::anyhow!("could not read the pairing code: {e}"))
            .and_then(|c| {
                let trimmed = c.trim().to_string();
                if trimmed.is_empty() {
                    Err(anyhow::anyhow!("the pairing code is empty"))
                } else {
                    Ok(trimmed)
                }
            })
    } else {
        read_piped_pairing_code(&mut std::io::stdin().lock())
    }
}

pub(crate) fn read_piped_pairing_code(reader: &mut dyn std::io::BufRead) -> Result<String> {
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|e| anyhow::anyhow!("could not read the pairing code from stdin: {e}"))?;
    let code = line.trim().to_string();
    if code.is_empty() {
        return Err(anyhow::anyhow!(
            "no pairing code on stdin; pipe one or run on a terminal for the prompt"
        ));
    }
    Ok(code)
}

/// Handle `sync` subcommands.
pub(crate) fn handle(client: &Client, action: SyncCommand) -> Result<()> {
    match action {
        SyncCommand::Enable { folder, join } => {
            let folder_abs = if folder.is_relative() {
                std::env::current_dir()
                    .map(|cwd| cwd.join(&folder))
                    .unwrap_or(folder)
            } else {
                folder
            };
            let folder_str = folder_abs.to_string_lossy().into_owned();
            let pairing_code = if join {
                Some(read_pairing_code()?)
            } else {
                None
            };
            let res = client.sync_enable(&folder_str, pairing_code.as_deref())?;
            emit(&format!(
                "sync enabled (folder: {})",
                disp(res.status.folder.as_deref().unwrap_or(&folder_str))
            ));
            emit(&format!("device id: {}", res.status.device_id));
            if let Some(code) = res.pairing_code {
                emit(&format!(
                    "pairing code (keep secret; enter on another device with --join):\n{code}"
                ));
            }
            for warn in res.warnings {
                emit(&format!("warning: {}", disp(&warn)));
            }
        }
        SyncCommand::Status { json } => {
            let status = client.sync_status()?;
            if json {
                emit(&serde_json::to_string(&status)?);
            } else {
                for line in format_sync_status(&status) {
                    emit(&line);
                }
            }
        }
        SyncCommand::Now { json } => {
            let res = client.sync_now()?;
            if json {
                emit(&serde_json::to_string(&res)?);
            } else {
                emit(&format!(
                    "synced: {} peer(s), {} change(s), {} new conflict(s), {} compacted tombstone(s)",
                    res.peers_read,
                    res.applied_changes,
                    res.new_conflicts,
                    res.compacted_tombstones
                ));
                for warn in res.warnings {
                    emit(&format!("warning: {}", disp(&warn)));
                }
            }
        }
        SyncCommand::Unpair { delete_file } => {
            client.sync_unpair(delete_file)?;
            if delete_file {
                emit("sync unpaired and device file deleted (local data kept intact)");
            } else {
                emit("sync unpaired (local data kept intact)");
            }
        }
        SyncCommand::ShowCode => {
            let code = client.sync_show_code()?;
            emit(&code);
        }
        SyncCommand::RotateKey => {
            let code = client.sync_rotate_key()?;
            emit("sync key rotated; re-pair surviving devices with:");
            emit(&code);
        }
        SyncCommand::Conflicts { all, json } => {
            let rows = client.sync_conflicts(all)?;
            if json {
                emit(&serde_json::to_string(&rows)?);
            } else if rows.is_empty() {
                emit("no sync conflicts");
            } else {
                for line in format_sync_conflicts(&rows) {
                    emit(&line);
                }
            }
        }
        SyncCommand::Restore { id } => {
            client.sync_restore_conflict(&id)?;
            emit(&format!(
                "restored conflict {}; run `timetrack sync now` to propagate",
                disp(&id)
            ));
        }
        SyncCommand::Repair { json } => {
            let res = client.sync_repair()?;
            if json {
                emit(&serde_json::to_string(&res)?);
            } else {
                emit(&format!(
                    "repaired: {} peer(s), {} change(s), {} new conflict(s), {} compacted tombstone(s)",
                    res.peers_read,
                    res.applied_changes,
                    res.new_conflicts,
                    res.compacted_tombstones
                ));
                for warn in res.warnings {
                    emit(&format!("warning: {}", disp(&warn)));
                }
            }
        }
    }
    Ok(())
}
