/* cli/main.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! The TimeTrack terminal client.
//!
//! One-shot commands only (§18): each invocation does one thing, prints
//! one result, and exits -- `timetrack quick -m 15` between two commands
//! on some other project. Bare `timetrack` prints `status`, the
//! between-commands glance. There is no TUI; interactive editing is the
//! GUI's job. The store lives in the service, so closing the terminal
//! never loses anything.
//!
//! # The four entry methods
//!
//! Each of REQUIREMENTS §5's methods is a subcommand, named for what it does
//! rather than which UI gesture it came from:
//!
//! - `add`      explicit start and end (method 1)
//! - `duration` a duration ending now (method 2)
//! - `past`     a duration ending earlier (method 3)
//! - `quick`    one of the fixed buckets (method 4)
//!
//! And the three ways time comes back off, which are deliberately separate
//! commands because they are separate operations (REQUIREMENTS §5):
//!
//! - `shorten` moves an endpoint, keeping the entry
//! - `undo`    removes the entry a quick add created
//! - `delete`  removes any entry, on purpose
//!
//! Plus the two §8 restructuring operations:
//!
//! - `split` divides one entry in two at a moment (total unchanged)
//! - `merge` fuses entries into their union (overlaps collapse, so the total
//!   can shrink -- the confirmation says by how much)
//!
//! And the small edits: `set-text` rewrites a description, `set-project`
//! moves an entry between projects, `unarchive` reverses `archive`,
//! `delete-project` removes a project that has no entries left.

mod cmd;
mod format;

#[cfg(test)]
mod tests;

use anyhow::Result;
use clap::{Parser, Subcommand};
use format::disp;
use std::path::PathBuf;
use std::time::Duration;
use timetrack_proto::{Client, ClientError, no_service_hint};

/// How long to wait for the service to appear before giving up.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Parser, Debug)]
#[command(
    name = "timetrack",
    version,
    about = "TimeTrack terminal client",
    long_about = "Control the TimeTrack service from the terminal.\n\n\
                  The service owns the store and does all the aggregation; this \
                  is a client, so closing the terminal never loses tracked time. \
                  With no subcommand, prints the status (this week's total first)."
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

impl Cli {
    /// The command to run: bare `timetrack` is `status` (§18), the
    /// between-commands glance -- week total first, like the GUI hero.
    fn command_or_status(self) -> Command {
        self.command.unwrap_or(Command::Status { json: false })
    }
}

#[derive(Subcommand, Debug)]
enum Command {
    // --- the four add methods ---
    /// Method 1: record an explicit start and end.
    Add {
        /// Project to attribute the time to (id, name, or id prefix).
        /// Defaults to the first project.
        #[arg(short, long)]
        project: Option<String>,
        /// What you are working on.
        #[arg(short, long, default_value = "")]
        description: String,
        /// Start of the entry: `-90` for 90 minutes ago, or `09:30` today.
        #[arg(short = 'S', long, allow_hyphen_values = true)]
        start: String,
        /// End of the interval, in the same format as --start.
        #[arg(short = 'E', long, allow_hyphen_values = true)]
        end: String,
    },

    /// Method 2: record a duration ending now.
    Duration {
        /// Project to attribute the time to (id, name, or id prefix).
        /// Defaults to the first project.
        #[arg(short, long)]
        project: Option<String>,
        #[arg(short, long, default_value = "")]
        description: String,
        /// The duration, e.g. 90m, 1h30m or 45s.
        #[arg(short, long, value_name = "DURATION")]
        for_: String,
    },

    /// Method 3: record a duration ending at a given moment.
    Past {
        /// Project to attribute the time to (id, name, or id prefix).
        /// Defaults to the first project.
        #[arg(short, long)]
        project: Option<String>,
        #[arg(short, long, default_value = "")]
        description: String,
        /// The duration, e.g. 90m or 1h30m.
        #[arg(short, long, value_name = "DURATION")]
        for_: String,
        /// When it ended: `-120` for two hours ago, or `14:00` today.
        #[arg(short = 'E', long, allow_hyphen_values = true, default_value = "0")]
        ended: String,
    },

    /// Method 4: add one of the fixed buckets, ending now.
    Quick {
        /// Project to attribute the time to (id, name, or id prefix).
        /// Defaults to the first project.
        #[arg(short, long)]
        project: Option<String>,
        /// One of 5, 15, 30 or 60.
        #[arg(short, long)]
        minutes: i64,
        /// Confirm with a desktop notification as well as stdout. For
        /// launcher actions and keyboard shortcuts (#105), where stdout
        /// goes nowhere a person can see.
        #[arg(long)]
        notify: bool,
    },

    // --- the three ways time comes back off ---
    /// Move an entry's endpoints. Shortens without deleting.
    Shorten {
        /// The entry to change: its id or an unambiguous id prefix.
        id: String,
        /// New start, in the same format as add --start.
        #[arg(short = 'S', long, allow_hyphen_values = true)]
        start: Option<String>,
        /// New end.
        #[arg(short = 'E', long, allow_hyphen_values = true)]
        end: Option<String>,
    },

    /// Remove the entry a quick add created. Refuses anything else.
    Undo {
        /// The entry to remove: its id or an unambiguous id prefix.
        id: String,
    },

    /// Delete an entry outright.
    Delete {
        /// The entry to delete: its id or an unambiguous id prefix.
        id: String,
    },

    /// Rewrite an entry's description.
    SetText {
        /// The entry to change: its id or an unambiguous id prefix.
        id: String,
        /// The new description.
        #[arg(allow_hyphen_values = true)]
        text: String,
    },

    /// Move an entry to another project. Totals follow the entry.
    SetProject {
        /// The entry to move: its id or an unambiguous id prefix.
        id: String,
        /// The project id, name, or unambiguous id prefix.
        project: String,
    },

    // --- split and merge (REQUIREMENTS §8) ---
    /// Split one entry into two at a given moment. The total is unchanged.
    Split {
        /// The entry to split: its id or an unambiguous id prefix.
        id: String,
        /// Where to split: `-30` for 30 minutes ago, or `09:30` today.
        #[arg(short = 'A', long, allow_hyphen_values = true)]
        at: String,
    },

    /// Merge entries into one spanning earliest start to latest end.
    /// Merging overlapping entries shrinks the total by the overlap.
    Merge {
        /// The entries to merge: two or more ids or unambiguous id prefixes.
        #[arg(required = true)]
        ids: Vec<String>,
        /// Confirm without prompting. The prompt states how the total changes.
        #[arg(short, long)]
        yes: bool,
    },

    // --- projects ---
    /// Create a project.
    Project {
        /// The project name.
        name: String,
    },

    /// Rename a project.
    Rename {
        /// The project id, name, or unambiguous id prefix.
        id: String,
        /// The new name.
        name: String,
    },

    /// Recolour a project. Colour is RRGGBB hex, e.g. `2ea043`.
    Recolour {
        /// The project id, name, or unambiguous id prefix.
        id: String,
        /// Six hex digits, with or without a leading `#`.
        colour: String,
    },

    /// Archive a project, keeping its history in totals.
    Archive {
        /// The project to archive: its id, name, or unambiguous id prefix.
        id: String,
    },

    /// Unarchive a project, making it selectable again.
    Unarchive {
        /// The project to unarchive: its id, name, or unambiguous id prefix.
        id: String,
    },

    /// Delete a project. Refused when it still has entries, and when it is
    /// the last one.
    DeleteProject {
        /// The project to delete: its id, name, or unambiguous id prefix.
        id: String,
    },

    /// Export entries as CSV (REQUIREMENTS §10).
    Export {
        /// What to export: `week` (the ISO week), `month` or `all`.
        /// Old spellings (`this-week`, `current-week`, `all-time`, ...) keep
        /// working via the shared scope table.
        #[arg(long, default_value = "all")]
        scope: String,
        /// Day inside the week or month to export (`YYYY-MM-DD`, alongside
        /// the existing moment spellings). Omitted means now; ignored by
        /// `all` without warning.
        #[arg(long, allow_hyphen_values = true)]
        at: Option<String>,
        /// First local day of a custom range (`YYYY-MM-DD`), with `--to`
        /// (#133). A range replaces `--scope`/`--at`.
        #[arg(long, allow_hyphen_values = true)]
        from: Option<String>,
        /// Last local day of a custom range, inclusive.
        #[arg(long, allow_hyphen_values = true)]
        to: Option<String>,
        /// Write to this file instead of stdout.
        #[arg(short, long)]
        out: Option<std::path::PathBuf>,
    },

    // --- reading ---
    /// Print the service snapshot as JSON (projects, entries, totals,
    /// timezone): the scriptable whole picture.
    Snapshot,

    /// Print this week, this month and the all-time total.
    Status {
        /// Print JSON for scripts instead of the human totals.
        #[arg(long)]
        json: bool,
    },

    /// List tracked entries, most recent first.
    List {
        /// Show at most this many entries.
        #[arg(short, long, default_value_t = 20)]
        limit: usize,
        /// Print a JSON array for scripts instead of the human list.
        #[arg(long)]
        json: bool,
        /// Only entries whose description, project name, or note
        /// contains this text (case-insensitive). Totals are unaffected:
        /// this narrows the list, never the sums (#131).
        #[arg(long)]
        search: Option<String>,
    },

    /// Import a TimeTrack CSV export (#132): projects match by name
    /// (missing ones are created), rows already present are skipped, so
    /// importing the same file twice changes nothing the second time.
    Import {
        /// The export file to read.
        file: std::path::PathBuf,
        /// Report what would be imported, changing nothing.
        #[arg(long)]
        dry_run: bool,
    },

    // --- external sources (§19, socket-only) ---
    /// Register an external calendar: a local `.ics` file, an
    /// `http(s)://` URL serving one, or a CalDAV collection URL
    /// (`--kind caldav`; its secret goes to the OS credential store
    /// via `source-set-credential`, with TIMETRACK_CALDAV_PASSWORD as
    /// the headless fallback until one is stored). Read-only either way.
    SourceAdd {
        /// File path, or URL when it starts with `http://`/`https://`.
        locator: String,
        /// Source kind: `ics_file`, `ics_url`, or `caldav`. Inferred
        /// from the locator when omitted (`.ics` URL or file path).
        #[arg(long)]
        kind: Option<String>,
        /// Project its suggestions confirm into (id, name, or id prefix).
        #[arg(short, long)]
        project: Option<String>,
        /// Display label; defaults to the file or URL's last part.
        #[arg(long, default_value = "")]
        label: String,
    },

    /// Edit a registered external source (#153): kind, locator, label
    /// and project mapping. Omitted flags keep the current value; the
    /// service re-validates the result exactly as on registration (bad
    /// kind, empty locator, a CalDAV password in the URL, or another
    /// source's identity all refuse).
    SourceUpdate {
        /// Source id or unambiguous id prefix (from `sources`).
        id: String,
        /// New kind: `ics_file`, `ics_url`, or `caldav`.
        #[arg(long)]
        kind: Option<String>,
        /// New file path or URL.
        #[arg(long)]
        locator: Option<String>,
        /// New project mapping (id, name, or id prefix).
        #[arg(short, long, conflicts_with = "clear_project")]
        project: Option<String>,
        /// Drop the project mapping instead of setting one.
        #[arg(long)]
        clear_project: bool,
        /// New display label; empty re-derives it from the locator.
        #[arg(long)]
        label: Option<String>,
    },

    /// List registered external sources.
    Sources,

    /// Discover a CalDAV account's calendar/task collections from a
    /// server, account, principal, or home URL (#150), so collections
    /// can be registered without hand-constructing URLs. Read-only:
    /// registers nothing — each found URL becomes a source through
    /// `source-add --kind caldav`.
    SourceDiscover {
        /// Server, account, principal, or home URL to discover from.
        endpoint: String,
        /// Lend a registered source's stored credential to the
        /// discovery (source id or prefix from `sources`); without one
        /// the endpoint's userinfo and TIMETRACK_CALDAV_PASSWORD apply.
        #[arg(long)]
        source: Option<String>,
        /// Print a JSON array for scripts instead of the human list.
        #[arg(long)]
        json: bool,
    },

    /// Fetch one source (or all) now and store new suggestions.
    /// Fetching creates no entries — `confirm` does that.
    Refresh {
        /// Source id or prefix (from `sources`); omitted refreshes all.
        id: Option<String>,
    },

    /// List pending suggestions from external sources.
    Suggestions {
        /// Print a JSON array for scripts instead of the human list.
        #[arg(long)]
        json: bool,
    },

    /// Turn a suggestion into a real entry.
    Confirm {
        /// Suggestion id (from `suggestions`).
        id: String,
        /// Project override (id, name, or id prefix); default is the source's map.
        #[arg(short, long)]
        project: Option<String>,
    },

    /// Dismiss a suggestion; it will not be offered again.
    Dismiss {
        /// Suggestion id (from `suggestions`).
        id: String,
    },

    /// Store a source's secret in the OS credential store (#149). The
    /// secret is never an argument: it is prompted for (un-echoed) on
    /// a terminal, or read as the first stdin line when piped.
    SourceSetCredential {
        /// Source id or unambiguous id prefix (from `sources`).
        id: String,
        /// Login name; defaults to the `user@` in the source URL.
        #[arg(short, long)]
        username: Option<String>,
    },

    /// Forget a source's stored secret.
    SourceRemoveCredential {
        /// Source id or unambiguous id prefix (from `sources`).
        id: String,
    },

    /// Delete a source, its still-pending suggestions, and its
    /// stored secret (#153). Decided suggestions stay as history, and
    /// confirmed entries stay.
    SourceRemove {
        /// Source id or unambiguous id prefix (from `sources`).
        id: String,
    },

    // --- folder sync (ADR 0020, #173) ---
    /// Encrypted per-device folder sync.
    Sync {
        #[command(subcommand)]
        action: SyncCommand,
    },
}

#[derive(Subcommand, Debug, PartialEq)]
enum SyncCommand {
    /// Enable folder sync, generating a new key or joining an existing folder (--join).
    Enable {
        /// Shared folder path (Syncthing, Nextcloud, USB stick, NFS, etc.).
        folder: PathBuf,
        /// Pair with an existing sync folder using a pairing code from another device
        /// (prompted on a terminal or read from stdin when piped; never passed in argv).
        #[arg(long)]
        join: bool,
    },
    /// Show sync configuration, watermarks, known peers, and unresolved conflicts.
    Status {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Pull peer envelopes, merge changes, and publish this device's snapshot now.
    Now {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Disable sync and remove the sync key from this device, keeping all local data.
    Unpair {
        /// Also delete this device's envelope file from the sync folder.
        #[arg(long)]
        delete_file: bool,
    },
    /// Print the pairing code for this device's sync key.
    ShowCode,
    /// Generate a fresh sync key and re-publish (re-pair surviving devices afterwards).
    RotateKey,
    /// List losing edits/deletes preserved in the local conflict journal.
    Conflicts {
        /// Include already-restored conflicts.
        #[arg(long)]
        all: bool,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Restore a losing record from the conflict journal with a fresh timestamp.
    Restore {
        /// Conflict id or unambiguous id prefix (from `sync conflicts`).
        id: String,
    },
    /// Drop stale departed/pre-compaction state, pull-merge active peers, and reseed.
    Repair {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

/// Synchronous one-shot client: each command connects over the local socket,
/// runs one request/response exchange (or two when resolving older entries),
/// and exits.
fn main() -> Result<()> {
    run()
}

fn run() -> Result<()> {
    let cli = Cli::parse();

    // `wait_for_service` waits for the service to answer on its socket
    // (spawning it once if nothing does), and gives up with the shared
    // guidance -- so a missing service says what to do about it.
    let client = Client::wait_for_service(CONNECT_TIMEOUT)?;
    dispatch(client, cli.command_or_status()).map_err(explain)
}

/// A failure the user can act on, in the words the other clients use.
///
/// The three clients say the same thing about a missing service, so the
/// wording comes from the protocol crate rather than from here. A refusal
/// from the service keeps its own wording.
fn explain(err: anyhow::Error) -> anyhow::Error {
    if matches!(
        err.downcast_ref::<ClientError>(),
        Some(ClientError::NoService)
    ) {
        return anyhow::anyhow!(no_service_hint());
    }
    // A refusal arrives three layers deep (`ClientError::Service` →
    // `ServiceError::Rule` → the rule), every layer displaying the same
    // wording, so the anyhow chain prints it three times (`Error` plus
    // `Caused by` 0 and 1). Flatten refusals to the single wording the
    // service sent.
    if let Some(client) = err.downcast_ref::<ClientError>() {
        return anyhow::anyhow!("{}", disp(&client.to_string()));
    }
    // A refusal can embed stored text (a duplicate project name, say), and
    // `main`'s `Error: …` line would print it raw to the terminal (#101).
    // Clean messages keep their typed error; only a message that actually
    // carries control characters is rebuilt from its sanitized wording.
    let text = err.to_string();
    let clean = disp(&text);
    if clean == text {
        err
    } else {
        anyhow::anyhow!(clean)
    }
}

fn dispatch(client: Client, command: Command) -> Result<()> {
    match command {
        Command::Add { .. }
        | Command::Duration { .. }
        | Command::Past { .. }
        | Command::Quick { .. }
        | Command::Shorten { .. }
        | Command::Undo { .. }
        | Command::Delete { .. }
        | Command::SetText { .. }
        | Command::SetProject { .. }
        | Command::Split { .. }
        | Command::Merge { .. } => cmd::entries::handle(&client, command),

        Command::Project { .. }
        | Command::Rename { .. }
        | Command::Recolour { .. }
        | Command::Archive { .. }
        | Command::Unarchive { .. }
        | Command::DeleteProject { .. } => cmd::projects::handle(&client, command),

        Command::Export { .. } | Command::Import { .. } => cmd::export::handle(&client, command),

        Command::Snapshot | Command::Status { .. } | Command::List { .. } => {
            cmd::handle_read(&client, command)
        }

        Command::SourceAdd { .. }
        | Command::SourceUpdate { .. }
        | Command::Sources
        | Command::SourceDiscover { .. }
        | Command::Refresh { .. }
        | Command::Suggestions { .. }
        | Command::Confirm { .. }
        | Command::Dismiss { .. }
        | Command::SourceSetCredential { .. }
        | Command::SourceRemoveCredential { .. }
        | Command::SourceRemove { .. } => cmd::sources::handle(&client, command),

        Command::Sync { action } => cmd::sync::handle(&client, action),
    }
}
