# Architecture

This is the shortest tour of how the pieces fit. For the decisions behind them, read [`docs/adr/`](adr/README.md); for the agreed behaviour, read [`REQUIREMENTS.md`](../REQUIREMENTS.md) (especially §16–§20) and §15 for what is built.

## Crate map

| Crate | Responsibility | Must not depend on |
|---|---|---|
| `timetrack-core` | Domain model, entry rules, aggregation, CSV export/import, `.ics` parsing, timezone-aware bucketing. Every operation takes an explicit timestamp and optional `Tz` — no clock, no GUI, no IPC, no async. Its `storage` module is only the legacy JSON reader for the one-time import. | The other TimeTrack crates; async; a clock |
| `timetrack-store` | Embedded SQLite persistence: schema migrations, legacy JSON import, sync metadata, tombstones, sync state and conflict journal. Only the service opens it. | GUI, IPC |
| `timetrack-proto` | Wire contract (serde structs for requests, replies and errors) plus the local-socket client/transport used by every front end. `desktop_notify` is the only D-Bus use (freedesktop notifications). | Storage, GUI |
| `timetrack-service` | Owns the store, clock and timezone; applies core rules and aggregation; serves the local socket; fetches external sources; runs folder sync. | GUI code; `zbus` 6 |
| `timetrack-cli` | One-shot terminal client (ADR 0016): one subcommand, one result, exit. | GUI |
| `timetrack-gui` | gpui desktop client: Home / Projects / Export / Sync surfaces. Ships in the AppImage. | Storage |
| `timetrack-tray` | Host StatusNotifierItem tray item on the session bus (D-Bus is the protocol it speaks) plus a socket client for service state. | The GUI |
| `timetrack-update` | AppImage self-update check against GitHub releases; used by the GUI only. | — |

No crate in the workspace may pull in `tokio`; this is enforced by `deny.toml` and `scripts/check-arch.sh` (ADR 0013 and the root manifest explain why each runtime piece is deliberately `async-io`/thread based).

## Service and local socket

All front ends talk to one local service; there is no shared database access and no bus transport for TimeTrack itself (the D-Bus service interfaces were retired in ADR 0017).

- **Transport** (`timetrack-proto/src/socket/`): length-prefixed JSON frames over a per-user Unix socket on Linux/macOS or a per-user ACL-restricted named pipe on Windows. `TIMETRACK_SOCKET` overrides the path; otherwise it is derived from `XDG_RUNTIME_DIR` (or a per-user temp path) on Unix and `%LOCALAPPDATA%\timetrack` on Windows. Frames are capped at 64 MiB.
- **One request per connection**: connect, send one `Request` frame, read one `Response` frame, close. The one long-lived connection is `Request::SubscribeChanged`: the service keeps it open and writes `Frame::Changed(revision)` after each persisted mutation.
- **Versioning**: `Request::ApiVersion` reports `SOCKET_API_VERSION` (currently 2). A mismatch is surfaced as `VersionMismatch` rather than silently mis-decoding; breaking contract changes bump the version.
- **Single instance**: before binding, the service takes an exclusive OS lock on a sibling `.lock` file; a second copy that cannot acquire it exits quietly, and any stale socket left by a crash is safely replaced once the lock is held (see `timetrack-service/src/socket.rs`).
- **Auto-spawn**: when no service answers, a client makes one best-effort attempt to spawn the sibling `timetrack-service` binary next to its own executable. `TIMETRACK_NO_AUTOSPAWN` disables it, and an explicit `TIMETRACK_SOCKET` suppresses it so a test rig owns its own service lifecycle.
- **Bounded work**: the server caps concurrent requests and subscribers (32 / 64), and calls time out client-side after `CALL_TIMEOUT` (10 s).
- **Consistent snapshots**: clients receive `Snapshot` / `WorkspaceState` views with a store `revision`; `WorkspaceState { since, entry_limit }` carries a targeted delta or a bounded, DST-aware entry slice (`ListEntries` handles server-side search separately).

## Persistence

The service alone opens `store.db` (SQLite, bundled, WAL mode, `synchronous = FULL`) beside the legacy `store.json` path:

- Numbered migrations run on open; a database written by a newer schema is refused loudly, never reset (schema version currently lives in `timetrack-store/src/schema.rs`).
- Every mutation is one transaction that bumps the store `revision`; persistence completes before the service acknowledges or emits `Changed`.
- On first v2 start, an existing `store.json` plus journal is imported once through the core's legacy loader; the JSON files stay untouched as backup/rollback.
- Records carry sync metadata (`created_at`, `updated_at`, writing `device_id`) and deletions leave tombstones, which is what ADR 0020's folder sync merges.

## Time and timezone

`timetrack-core` never reads the clock; callers pass instants and a `Tz` explicitly. The service is the single timezone authority: it resolves `TZ`/the system zone strictly (an unusable zone stops startup), refreshes the system zone live, and reports the zone name on every snapshot. Clients parse typed local times only through the snapshot zone (`Tz::from_snapshot`), never their own environment. DST transitions are resolved in the zone's wall clock, with skipped spring-forward times refused and repeated fall-back times taken as the first occurrence (ADR 0009).

## External sources and folder sync

- **External sources** (REQUIREMENTS §19, ADRs 0015/0019): the service fetches `.ics` files/URLs and CalDAV collections read-only, caches events/tasks as suggestions in SQLite, and only `confirm` turns one into an `External` entry carrying the external UID. CalDAV secrets live in the OS credential store and are referenced from the database; incremental CalDAV refresh uses sync tokens/CTags and ETags. No vendor-specific calendar APIs are built.
- **Folder sync** (REQUIREMENTS §20, ADR 0020): each device writes only its own encrypted snapshot into a user-held sync folder (XChaCha20-Poly1305 under a 256-bit key in the OS credential store). Merge is per-record last-writer-wins on `(updated_at, device_id)`, with tombstones compacted behind watermarks, stale peers quarantined, and losing edits kept in the local conflict journal. The service runs a best-effort 60 s sync loop when sync is enabled; sync is offline-first and never blocks the socket or mutations.

## Enforced rules

`scripts/check-arch.sh` is the mechanical guardrail and runs in CI's `arch` job:

1. Retired D-Bus service wording does not come back in `proto`, `service`, `gui`.
2. The tray's macOS backend never imports the Windows backend.
3. Production modules stay at or under 900 non-test lines; four legacy modules are allowlisted for decomposition (`core/src/ics.rs`, `service/src/caldav.rs`, `service/src/sync/merge.rs`, `proto/src/lib.rs`).
4. Dependency boundaries: no `zbus` 6 in the service, and no `tokio` anywhere in the workspace.
5. Documentation checks via `scripts/check-docs.sh`: relative links and anchors resolve, every ADR has a `Status:` line and an index entry, and retired phrases stay out of current docs.
6. CI's `deny` job runs `cargo deny check bans licenses sources` against `deny.toml`, enforcing the workspace `tokio` ban, the license allowlist and allowed registries over the desktop target graph.

The CLI reference `docs/cli.md` is snapshot-tested against clap's help output in `crates/timetrack-cli/src/tests.rs`.

## Where to read next

- New contributor setup and verification commands: [`CONTRIBUTING.md`](../CONTRIBUTING.md)
- Full CLI syntax: [`docs/cli.md`](cli.md)
- Decisions and their rejected alternatives: [`docs/adr/README.md`](adr/README.md)
- Current built vs. open work: `REQUIREMENTS.md` §15
