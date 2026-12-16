# TimeTrack CLI reference

Generated from the clap definitions in `crates/timetrack-cli/src/main.rs`. Do not edit by hand; regenerate with:

```sh
UPDATE_CLI_DOCS=1 cargo test -p timetrack-cli cli_reference_is_up_to_date
```

## `timetrack`

```text
Control the TimeTrack service from the terminal.

The service owns the store and does all the aggregation; this is a client, so closing the terminal never loses tracked time. With no subcommand, prints the status (this week's total first).

Usage: timetrack [COMMAND]

Commands:
  add                       Method 1: record an explicit start and end
  duration                  Method 2: record a duration ending now
  past                      Method 3: record a duration ending at a given moment
  quick                     Method 4: add one of the fixed buckets, ending now
  shorten                   Move an entry's endpoints. Shortens without deleting
  undo                      Remove the entry a quick add created. Refuses anything else
  delete                    Delete an entry outright
  set-text                  Rewrite an entry's description
  set-project               Move an entry to another project. Totals follow the entry
  split                     Split one entry into two at a given moment. The total is unchanged
  merge                     Merge entries into one spanning earliest start to latest end. Merging overlapping entries shrinks the total by the overlap
  project                   Create a project
  rename                    Rename a project
  recolour                  Recolour a project. Colour is RRGGBB hex, e.g. `2ea043`
  archive                   Archive a project, keeping its history in totals
  unarchive                 Unarchive a project, making it selectable again
  delete-project            Delete a project. Refused when it still has entries, and when it is the last one
  export                    Export entries as CSV (REQUIREMENTS §10)
  snapshot                  Print the service snapshot as JSON (projects, entries, totals, timezone): the scriptable whole picture
  status                    Print this week, this month and the all-time total
  list                      List tracked entries, most recent first
  import                    Import a TimeTrack CSV export (#132): projects match by name (missing ones are created), rows already present are skipped, so importing the same file twice changes nothing the second time
  source-add                Register an external calendar: a local `.ics` file, an `http(s)://` URL serving one, or a CalDAV collection URL (`--kind caldav`; its secret goes to the OS credential store via `source-set-credential`, with TIMETRACK_CALDAV_PASSWORD as the headless fallback until one is stored). Read-only either way
  source-update             Edit a registered external source (#153): kind, locator, label and project mapping. Omitted flags keep the current value; the service re-validates the result exactly as on registration (bad kind, empty locator, a CalDAV password in the URL, or another source's identity all refuse)
  sources                   List registered external sources
  source-discover           Discover a CalDAV account's calendar/task collections from a server, account, principal, or home URL (#150), so collections can be registered without hand-constructing URLs. Read-only: registers nothing — each found URL becomes a source through `source-add --kind caldav`
  refresh                   Fetch one source (or all) now and store new suggestions. Fetching creates no entries — `confirm` does that
  suggestions               List pending suggestions from external sources
  confirm                   Turn a suggestion into a real entry
  dismiss                   Dismiss a suggestion; it will not be offered again
  source-set-credential     Store a source's secret in the OS credential store (#149). The secret is never an argument: it is prompted for (un-echoed) on a terminal, or read as the first stdin line when piped
  source-remove-credential  Forget a source's stored secret
  source-remove             Delete a source, its still-pending suggestions, and its stored secret (#153). Decided suggestions stay as history, and confirmed entries stay
  sync                      Encrypted per-device folder sync
  help                      Print this message or the help of the given subcommand(s)

Options:
  -h, --help
          Print help (see a summary with '-h')

  -V, --version
          Print version
```

### `timetrack add`

```text
Method 1: record an explicit start and end

Usage: add [OPTIONS] --start <START> --end <END>

Options:
  -p, --project <PROJECT>
          Project to attribute the time to (id, name, or id prefix). Defaults to the first project

  -d, --description <DESCRIPTION>
          What you are working on
          
          [default: ""]

  -S, --start <START>
          Start of the entry: `-90` for 90 minutes ago, or `09:30` today

  -E, --end <END>
          End of the interval, in the same format as --start

  -h, --help
          Print help
```

### `timetrack duration`

```text
Method 2: record a duration ending now

Usage: duration [OPTIONS] --for <DURATION>

Options:
  -p, --project <PROJECT>
          Project to attribute the time to (id, name, or id prefix). Defaults to the first project

  -d, --description <DESCRIPTION>
          [default: ""]

  -f, --for <DURATION>
          The duration, e.g. 90m, 1h30m or 45s

  -h, --help
          Print help
```

### `timetrack past`

```text
Method 3: record a duration ending at a given moment

Usage: past [OPTIONS] --for <DURATION>

Options:
  -p, --project <PROJECT>
          Project to attribute the time to (id, name, or id prefix). Defaults to the first project

  -d, --description <DESCRIPTION>
          [default: ""]

  -f, --for <DURATION>
          The duration, e.g. 90m or 1h30m

  -E, --ended <ENDED>
          When it ended: `-120` for two hours ago, or `14:00` today
          
          [default: 0]

  -h, --help
          Print help
```

### `timetrack quick`

```text
Method 4: add one of the fixed buckets, ending now

Usage: quick [OPTIONS] --minutes <MINUTES>

Options:
  -p, --project <PROJECT>
          Project to attribute the time to (id, name, or id prefix). Defaults to the first project

  -m, --minutes <MINUTES>
          One of 5, 15, 30 or 60

      --notify
          Confirm with a desktop notification as well as stdout. For launcher actions and keyboard shortcuts (#105), where stdout goes nowhere a person can see

  -h, --help
          Print help
```

### `timetrack shorten`

```text
Move an entry's endpoints. Shortens without deleting

Usage: shorten [OPTIONS] <ID>

Arguments:
  <ID>
          The entry to change: its id or an unambiguous id prefix

Options:
  -S, --start <START>
          New start, in the same format as add --start

  -E, --end <END>
          New end

  -h, --help
          Print help
```

### `timetrack undo`

```text
Remove the entry a quick add created. Refuses anything else

Usage: undo <ID>

Arguments:
  <ID>
          The entry to remove: its id or an unambiguous id prefix

Options:
  -h, --help
          Print help
```

### `timetrack delete`

```text
Delete an entry outright

Usage: delete <ID>

Arguments:
  <ID>
          The entry to delete: its id or an unambiguous id prefix

Options:
  -h, --help
          Print help
```

### `timetrack set-text`

```text
Rewrite an entry's description

Usage: set-text <ID> <TEXT>

Arguments:
  <ID>
          The entry to change: its id or an unambiguous id prefix

  <TEXT>
          The new description

Options:
  -h, --help
          Print help
```

### `timetrack set-project`

```text
Move an entry to another project. Totals follow the entry

Usage: set-project <ID> <PROJECT>

Arguments:
  <ID>
          The entry to move: its id or an unambiguous id prefix

  <PROJECT>
          The project id, name, or unambiguous id prefix

Options:
  -h, --help
          Print help
```

### `timetrack split`

```text
Split one entry into two at a given moment. The total is unchanged

Usage: split --at <AT> <ID>

Arguments:
  <ID>
          The entry to split: its id or an unambiguous id prefix

Options:
  -A, --at <AT>
          Where to split: `-30` for 30 minutes ago, or `09:30` today

  -h, --help
          Print help
```

### `timetrack merge`

```text
Merge entries into one spanning earliest start to latest end. Merging overlapping entries shrinks the total by the overlap

Usage: merge [OPTIONS] <IDS>...

Arguments:
  <IDS>...
          The entries to merge: two or more ids or unambiguous id prefixes

Options:
  -y, --yes
          Confirm without prompting. The prompt states how the total changes

  -h, --help
          Print help
```

### `timetrack project`

```text
Create a project

Usage: project <NAME>

Arguments:
  <NAME>
          The project name

Options:
  -h, --help
          Print help
```

### `timetrack rename`

```text
Rename a project

Usage: rename <ID> <NAME>

Arguments:
  <ID>
          The project id, name, or unambiguous id prefix

  <NAME>
          The new name

Options:
  -h, --help
          Print help
```

### `timetrack recolour`

```text
Recolour a project. Colour is RRGGBB hex, e.g. `2ea043`

Usage: recolour <ID> <COLOUR>

Arguments:
  <ID>
          The project id, name, or unambiguous id prefix

  <COLOUR>
          Six hex digits, with or without a leading `#`

Options:
  -h, --help
          Print help
```

### `timetrack archive`

```text
Archive a project, keeping its history in totals

Usage: archive <ID>

Arguments:
  <ID>
          The project to archive: its id, name, or unambiguous id prefix

Options:
  -h, --help
          Print help
```

### `timetrack unarchive`

```text
Unarchive a project, making it selectable again

Usage: unarchive <ID>

Arguments:
  <ID>
          The project to unarchive: its id, name, or unambiguous id prefix

Options:
  -h, --help
          Print help
```

### `timetrack delete-project`

```text
Delete a project. Refused when it still has entries, and when it is the last one

Usage: delete-project <ID>

Arguments:
  <ID>
          The project to delete: its id, name, or unambiguous id prefix

Options:
  -h, --help
          Print help
```

### `timetrack export`

```text
Export entries as CSV (REQUIREMENTS §10)

Usage: export [OPTIONS]

Options:
      --scope <SCOPE>
          What to export: `week` (the ISO week), `month` or `all`. Old spellings (`this-week`, `current-week`, `all-time`, ...) keep working via the shared scope table
          
          [default: all]

      --at <AT>
          Day inside the week or month to export (`YYYY-MM-DD`, alongside the existing moment spellings). Omitted means now; ignored by `all` without warning

      --from <FROM>
          First local day of a custom range (`YYYY-MM-DD`), with `--to` (#133). A range replaces `--scope`/`--at`

      --to <TO>
          Last local day of a custom range, inclusive

  -o, --out <OUT>
          Write to this file instead of stdout

  -h, --help
          Print help
```

### `timetrack snapshot`

```text
Print the service snapshot as JSON (projects, entries, totals, timezone): the scriptable whole picture

Usage: snapshot

Options:
  -h, --help
          Print help
```

### `timetrack status`

```text
Print this week, this month and the all-time total

Usage: status [OPTIONS]

Options:
      --json
          Print JSON for scripts instead of the human totals

  -h, --help
          Print help
```

### `timetrack list`

```text
List tracked entries, most recent first

Usage: list [OPTIONS]

Options:
  -l, --limit <LIMIT>
          Show at most this many entries
          
          [default: 20]

      --json
          Print a JSON array for scripts instead of the human list

      --search <SEARCH>
          Only entries whose description, project name, or note contains this text (case-insensitive). Totals are unaffected: this narrows the list, never the sums (#131)

  -h, --help
          Print help
```

### `timetrack import`

```text
Import a TimeTrack CSV export (#132): projects match by name (missing ones are created), rows already present are skipped, so importing the same file twice changes nothing the second time

Usage: import [OPTIONS] <FILE>

Arguments:
  <FILE>
          The export file to read

Options:
      --dry-run
          Report what would be imported, changing nothing

  -h, --help
          Print help
```

### `timetrack source-add`

```text
Register an external calendar: a local `.ics` file, an `http(s)://` URL serving one, or a CalDAV collection URL (`--kind caldav`; its secret goes to the OS credential store via `source-set-credential`, with TIMETRACK_CALDAV_PASSWORD as the headless fallback until one is stored). Read-only either way

Usage: source-add [OPTIONS] <LOCATOR>

Arguments:
  <LOCATOR>
          File path, or URL when it starts with `http://`/`https://`

Options:
      --kind <KIND>
          Source kind: `ics_file`, `ics_url`, or `caldav`. Inferred from the locator when omitted (`.ics` URL or file path)

  -p, --project <PROJECT>
          Project its suggestions confirm into (id, name, or id prefix)

      --label <LABEL>
          Display label; defaults to the file or URL's last part
          
          [default: ""]

  -h, --help
          Print help
```

### `timetrack source-update`

```text
Edit a registered external source (#153): kind, locator, label and project mapping. Omitted flags keep the current value; the service re-validates the result exactly as on registration (bad kind, empty locator, a CalDAV password in the URL, or another source's identity all refuse)

Usage: source-update [OPTIONS] <ID>

Arguments:
  <ID>
          Source id or unambiguous id prefix (from `sources`)

Options:
      --kind <KIND>
          New kind: `ics_file`, `ics_url`, or `caldav`

      --locator <LOCATOR>
          New file path or URL

  -p, --project <PROJECT>
          New project mapping (id, name, or id prefix)

      --clear-project
          Drop the project mapping instead of setting one

      --label <LABEL>
          New display label; empty re-derives it from the locator

  -h, --help
          Print help
```

### `timetrack sources`

```text
List registered external sources

Usage: sources

Options:
  -h, --help
          Print help
```

### `timetrack source-discover`

```text
Discover a CalDAV account's calendar/task collections from a server, account, principal, or home URL (#150), so collections can be registered without hand-constructing URLs. Read-only: registers nothing — each found URL becomes a source through `source-add --kind caldav`

Usage: source-discover [OPTIONS] <ENDPOINT>

Arguments:
  <ENDPOINT>
          Server, account, principal, or home URL to discover from

Options:
      --source <SOURCE>
          Lend a registered source's stored credential to the discovery (source id or prefix from `sources`); without one the endpoint's userinfo and TIMETRACK_CALDAV_PASSWORD apply

      --json
          Print a JSON array for scripts instead of the human list

  -h, --help
          Print help
```

### `timetrack refresh`

```text
Fetch one source (or all) now and store new suggestions. Fetching creates no entries — `confirm` does that

Usage: refresh [ID]

Arguments:
  [ID]
          Source id or prefix (from `sources`); omitted refreshes all

Options:
  -h, --help
          Print help
```

### `timetrack suggestions`

```text
List pending suggestions from external sources

Usage: suggestions [OPTIONS]

Options:
      --json
          Print a JSON array for scripts instead of the human list

  -h, --help
          Print help
```

### `timetrack confirm`

```text
Turn a suggestion into a real entry

Usage: confirm [OPTIONS] <ID>

Arguments:
  <ID>
          Suggestion id (from `suggestions`)

Options:
  -p, --project <PROJECT>
          Project override (id, name, or id prefix); default is the source's map

  -h, --help
          Print help
```

### `timetrack dismiss`

```text
Dismiss a suggestion; it will not be offered again

Usage: dismiss <ID>

Arguments:
  <ID>
          Suggestion id (from `suggestions`)

Options:
  -h, --help
          Print help
```

### `timetrack source-set-credential`

```text
Store a source's secret in the OS credential store (#149). The secret is never an argument: it is prompted for (un-echoed) on a terminal, or read as the first stdin line when piped

Usage: source-set-credential [OPTIONS] <ID>

Arguments:
  <ID>
          Source id or unambiguous id prefix (from `sources`)

Options:
  -u, --username <USERNAME>
          Login name; defaults to the `user@` in the source URL

  -h, --help
          Print help
```

### `timetrack source-remove-credential`

```text
Forget a source's stored secret

Usage: source-remove-credential <ID>

Arguments:
  <ID>
          Source id or unambiguous id prefix (from `sources`)

Options:
  -h, --help
          Print help
```

### `timetrack source-remove`

```text
Delete a source, its still-pending suggestions, and its stored secret (#153). Decided suggestions stay as history, and confirmed entries stay

Usage: source-remove <ID>

Arguments:
  <ID>
          Source id or unambiguous id prefix (from `sources`)

Options:
  -h, --help
          Print help
```

### `timetrack sync`

```text
Encrypted per-device folder sync

Usage: sync <COMMAND>

Commands:
  enable      Enable folder sync, generating a new key or joining an existing folder (--join)
  status      Show sync configuration, watermarks, known peers, and unresolved conflicts
  now         Pull peer envelopes, merge changes, and publish this device's snapshot now
  unpair      Disable sync and remove the sync key from this device, keeping all local data
  show-code   Print the pairing code for this device's sync key
  rotate-key  Generate a fresh sync key and re-publish (re-pair surviving devices afterwards)
  conflicts   List losing edits/deletes preserved in the local conflict journal
  restore     Restore a losing record from the conflict journal with a fresh timestamp
  repair      Drop stale departed/pre-compaction state, pull-merge active peers, and reseed
  help        Print this message or the help of the given subcommand(s)

Options:
  -h, --help
          Print help
```

#### `timetrack sync enable`

```text
Enable folder sync, generating a new key or joining an existing folder (--join)

Usage: enable [OPTIONS] <FOLDER>

Arguments:
  <FOLDER>
          Shared folder path (Syncthing, Nextcloud, USB stick, NFS, etc.)

Options:
      --join
          Pair with an existing sync folder using a pairing code from another device (prompted on a terminal or read from stdin when piped; never passed in argv)

  -h, --help
          Print help
```

#### `timetrack sync status`

```text
Show sync configuration, watermarks, known peers, and unresolved conflicts

Usage: status [OPTIONS]

Options:
      --json
          Output machine-readable JSON

  -h, --help
          Print help
```

#### `timetrack sync now`

```text
Pull peer envelopes, merge changes, and publish this device's snapshot now

Usage: now [OPTIONS]

Options:
      --json
          Output machine-readable JSON

  -h, --help
          Print help
```

#### `timetrack sync unpair`

```text
Disable sync and remove the sync key from this device, keeping all local data

Usage: unpair [OPTIONS]

Options:
      --delete-file
          Also delete this device's envelope file from the sync folder

  -h, --help
          Print help
```

#### `timetrack sync show-code`

```text
Print the pairing code for this device's sync key

Usage: show-code

Options:
  -h, --help
          Print help
```

#### `timetrack sync rotate-key`

```text
Generate a fresh sync key and re-publish (re-pair surviving devices afterwards)

Usage: rotate-key

Options:
  -h, --help
          Print help
```

#### `timetrack sync conflicts`

```text
List losing edits/deletes preserved in the local conflict journal

Usage: conflicts [OPTIONS]

Options:
      --all
          Include already-restored conflicts

      --json
          Output machine-readable JSON

  -h, --help
          Print help
```

#### `timetrack sync restore`

```text
Restore a losing record from the conflict journal with a fresh timestamp

Usage: restore <ID>

Arguments:
  <ID>
          Conflict id or unambiguous id prefix (from `sync conflicts`)

Options:
  -h, --help
          Print help
```

#### `timetrack sync repair`

```text
Drop stale departed/pre-compaction state, pull-merge active peers, and reseed

Usage: repair [OPTIONS]

Options:
      --json
          Output machine-readable JSON

  -h, --help
          Print help
```

