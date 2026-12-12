/* cli/cmd/mod.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Command-group handlers for `timetrack-cli`.

pub(crate) mod entries;
pub(crate) mod export;
pub(crate) mod projects;
pub(crate) mod sources;
pub(crate) mod sync;

use crate::Command;
use crate::format::{emit, list_entries_json, print_list_entries, print_status, status_json};
use anyhow::Result;
use timetrack_proto::Client;

/// Handle read-only glance commands (`snapshot`, `status`, `list`).
pub(crate) fn handle_read(client: &Client, command: Command) -> Result<()> {
    match command {
        Command::Snapshot => {
            let snap = client.snapshot()?;
            emit(&serde_json::to_string(&snap).expect("snapshots are always serializable"));
        }
        Command::Status { json } => {
            let snap = client.snapshot()?;
            if json {
                emit(&status_json(&snap));
            } else {
                print_status(&snap);
            }
        }
        Command::List {
            limit,
            json,
            search,
        } => {
            let page = client.list_entries(search.as_deref(), 0, limit)?;
            if json {
                emit(&list_entries_json(&page.entries));
            } else {
                print_list_entries(&page.entries, search.is_some());
            }
        }
        other => unreachable!("non-read command routed to cmd::handle_read: {other:?}"),
    }
    Ok(())
}
