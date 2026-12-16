# Agent guide

TimeTrack is a Rust workspace: one local-first time tracker with a service owning SQLite, a gpui GUI, a one-shot CLI, and a tray. See [`docs/architecture.md`](docs/architecture.md) for the crate boundaries and transport, and [`docs/README.md`](docs/README.md) for the full docs map.

## Before changing behaviour

- Read [`REQUIREMENTS.md`](REQUIREMENTS.md) (the spec; §15 is build status against it) and [`GLOSSARY.md`](GLOSSARY.md) — use its terms (entry, project, export, sync snapshot, …) and avoid its listed synonyms.
- Read the ADRs touching your area in [`docs/adr/`](docs/adr/README.md); their decisions stand unless explicitly reopened. If your change contradicts one, surface it instead of silently overriding it.
- Use `rg` to locate code and tests; `cargo test` and `cargo clippy` are the fast feedback loops.

## Commands

```sh
cargo build --release
cargo build --package timetrack-service     # the tray round-trip test spawns the debug service binary
cargo test --workspace --features timetrack-gui/portal-stub
cargo clippy --workspace --all-targets --locked --features timetrack-gui/portal-stub -- -D warnings
cargo fmt --all -- --check
cargo deny check bans licenses sources     # deny.toml: bans/licenses/sources (needs cargo-deny)
bash scripts/check-arch.sh                   # architecture rules + docs checks (scripts/check-docs.sh)
bash scripts/e2e.sh                          # end-to-end rig against a real service
bash scripts/gui-smoke.sh                    # headless Wayland GUI smoke (Sway + software Vulkan)
UPDATE_CLI_DOCS=1 cargo test -p timetrack-cli cli_reference_is_up_to_date   # after changing CLI commands/flags
```

Full contributor setup, coverage commands and release rules: [`CONTRIBUTING.md`](CONTRIBUTING.md).

## Code map

| Path | What lives there |
|---|---|
| `crates/timetrack-core/` | Pure domain: model, rules, aggregation, CSV export/import, `.ics` parsing, timezone bucketing. No clock, GUI, IPC, or async. `storage.rs` is the legacy JSON reader for the one-time import. |
| `crates/timetrack-store/` | SQLite persistence (WAL, migrations, synced metadata, tombstones, sync state/conflict journal). Opened only by the service. |
| `crates/timetrack-proto/` | Wire contract and local-socket client/transport (`socket/`), shared by all front ends. `desktop_notify` is the only D-Bus use here. |
| `crates/timetrack-service/` | Socket server, owns store/clock/timezone; `interface/` (request handlers), `caldav.rs` `credentials.rs` (external sources), `sync/` (folder sync), `platform.rs` (per-OS data dirs). |
| `crates/timetrack-cli/` | One-shot CLI subcommands (`main.rs`, `cmd/`, `format.rs`, tests in `tests.rs`). `docs/cli.md` is generated from its clap definitions. |
| `crates/timetrack-gui/` | gpui desktop client (`app/`: render, dialogs, export, source sync, theme, tests). |
| `crates/timetrack-tray/` | StatusNotifierItem tray (D-Bus protocol) + socket client; native Windows/macOS backends. |
| `crates/timetrack-update/` | AppImage self-update check used by the GUI. |
| `data/` | Desktop entries, metainfo, icons. |
| `packaging/` | `windows/` (Inno Setup) and `macos/` (app bundle/DMG) packaging and their contracts. |
| `scripts/` | `check-arch.sh` + `check-docs.sh` (guardrails), `e2e.sh`, `gui-smoke.sh`, `gui-launch-smoke.sh`, `mint-version.sh`. |
| `docs/` | `architecture.md`, `cli.md` (generated), `adr/`, `design/`, `agents/` (agent-tool configuration, not project docs). |

## Hard rules

- No `tokio` anywhere in the workspace; the service must not depend on `zbus` 6. Both are enforced by `scripts/check-arch.sh` and `deny.toml`.
- The service is the only process that opens `store.db`; clients go through `timetrack-proto`.
- Keep production modules at or under 900 non-test lines unless already allowlisted (see `scripts/check-arch.sh`).
- New ADRs: `Status:` line plus an entry in `docs/adr/README.md`. `docs/cli.md` regenerates via the env-gated test above.
- Do not hand-edit generated `docs/cli.md`; change the CLI, then regenerate.

## Issue tracker and triage

Issues live as GitHub issues on `sequ-r/timetrack` via the `gh` CLI; triage labels are `needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`. The agent workflow conventions behind the skills are in [`docs/agents/`](docs/agents/domain.md).
