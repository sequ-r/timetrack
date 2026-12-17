# Contributing to TimeTrack

This is the contributor guide: setup, checks, CI, releases and review rules. For using the app see [`README.md`](README.md), and for a map of all documentation see [`docs/README.md`](docs/README.md).

## Requirements

- Rust 1.100 or newer (the crates are edition 2024; gpui 0.3.0 uses APIs stabilized in 1.100). CI pins the toolchain to 1.100.1 in `.github/actions/setup/action.yml` so builds track the declared floor rather than a moving `stable`.
- On Linux the GUI additionally needs the system libraries gpui links against:

```sh
# Debian/Ubuntu
apt install libxkbcommon-dev libxkbcommon-x11-dev libfreetype-dev libfontconfig-dev
```

## Building and testing

```sh
cargo build --release

# The tray's round-trip test spawns the debug service binary, which `cargo test`
# does not build (it compiles test harnesses, not binaries):
cargo build --package timetrack-service

cargo test --workspace --features timetrack-gui/portal-stub   # unit tests (GUI tests need the system libs above)
bash scripts/check-arch.sh                                    # architecture + docs guardrails
bash scripts/e2e.sh                                           # end-to-end checks against a real service
bash scripts/gui-smoke.sh                                     # Wayland GUI checks: Sway headless launch, service IPC, Dark/Light/System themes
```

The checks CI runs, matching `.github/workflows/ci.yml`:

```sh
cargo fmt --all -- --check
bash scripts/check-arch.sh
cargo clippy --workspace --all-targets --locked --features timetrack-gui/portal-stub -- -D warnings
cargo build --locked --package timetrack-service
cargo test --workspace --locked --features timetrack-gui/portal-stub
cargo deny check bans licenses sources   # requires cargo-deny; CI enforces deny.toml
bash scripts/e2e.sh
bash scripts/gui-smoke.sh
```

Notes on the rigs:

- `scripts/check-arch.sh` enforces the architectural rules (retired D-Bus phrasing, tray backend isolation, the 900-line module ceiling, the no-tokio/no-zbus-6 dependency boundaries) and calls `scripts/check-docs.sh` (links/anchors, ADR status lines and index, stale phrases). See [`docs/architecture.md`](docs/architecture.md).
- `gui-smoke.sh` runs the GUI against a headless Sway Wayland compositor (`WLR_BACKENDS=headless`, `WLR_RENDERER=pixman`, `WLR_LIBINPUT_NO_DEVICES=1`, or your active Wayland session with `TT_USE_SESSION_WAYLAND=1`), using software Vulkan/OpenGL (`mesa-vulkan-drivers` / `vulkan-swrast`, or an extracted driver via `TT_LAVAPIPE_DIR`) so runners without a GPU present cleanly. Without Sway or a live Wayland socket, `TT_ALLOW_HEADLESS=1` still exercises startup, service IPC and shutdown via GPUI's headless backend.
- The `portal-stub` feature compiles in the save-dialog stub the GUI smoke check drives: there is no live portal on a headless compositor. A released binary is built **without** it, so there is no stub in it to arm — the system save dialog cannot be talked out of the way by an environment variable.

### Coverage

Coverage is informational, never a gate (#111). One-time setup (`rustup component add llvm-tools-preview && cargo install cargo-llvm-cov --locked`), then:

```sh
# Pre-build the binaries the tray round-trip test spawns into llvm-cov's
# target dir (it cleans that dir before building, hence --no-clean):
cargo build --package timetrack-service --package timetrack-tray --target-dir target/llvm-cov-target
cargo llvm-cov --no-clean --workspace --features timetrack-gui/portal-stub --summary-only
cargo llvm-cov report --html --output-dir coverage-html   # browsable per-line report
```

CI runs the same commands in the non-blocking `coverage` job, posts the summary to the workflow run's job summary, and uploads the HTML report as a run artifact. The per-crate breakdown lives in that job's output rather than being pinned in prose here, where it would go stale; suite counts likewise drift as tests are added.

## Documentation

Read `REQUIREMENTS.md` before adding behaviour (it is the agreed specification; flag any contradiction instead of silently overriding it), use the words in `GLOSSARY.md` (entry, project, export, … — never interval, tag, report), and read the `docs/adr/` notes touching your area; their decisions stand unless explicitly reopened. [`docs/README.md`](docs/README.md) maps where each kind of document lives.

Two docs are checked mechanically:

- **`docs/cli.md`** is generated from the clap definitions in `crates/timetrack-cli/src/main.rs`. Regenerate it after changing any CLI command or flag:

  ```sh
  UPDATE_CLI_DOCS=1 cargo test -p timetrack-cli cli_reference_is_up_to_date
  ```

  The same test fails in `cargo test` when the committed reference is stale.
- **Links, anchors, ADR status lines and retired phrases** are checked by `scripts/check-docs.sh` (part of `scripts/check-arch.sh`). Every ADR needs a `Status:` line and an entry in `docs/adr/README.md`; add new decisions there.

Keep volatile facts (exact test counts, coverage percentages, "current version") out of prose or in a single generated place — prefer pointing at the command or artifact that produces them.

## CI and release pipeline

CI runs the checks above on every pull request (`.github/workflows/ci.yml`: rustfmt, arch checks, clippy, `cargo test --workspace`, `cargo deny check bans licenses sources`, the service rig and the GUI smoke check, each job on its own so a red run names the one that failed). The coverage and audit jobs are informational and post their output without gating. Docs-only pull requests still run rustfmt and arch checks (including the docs checks), while the heavy build steps are skipped with their required checks staying green. A failed smoke check uploads the screenshots and logs it took (`TT_SMOKE_ARTIFACTS`) as a run artifact. The weekly schedule runs only the audit and deny jobs, so new advisories surface without a push.

Every push to `main` runs `release.yml`, which calls `ci.yml` once as its `checks` job (so a main push is not checked twice) and runs a `changes` gate. Only runtime changes — `crates/**` excluding test-only files (`tests.rs`, `tests/`, `testsupport.rs`), `Cargo.toml`, `Cargo.lock`, `build-appimage.sh`, `data/**`, `packaging/**`, `scripts/mint-version.sh` — mint the run's version, build the AppImage, the Windows installer and the macOS disk image, tag the commit and publish the release. Documentation and test-only changes run CI but release nothing. The signing and publishing jobs run under the protected `release` environment, which requires maintainer approval; dispatching `release.yml` by hand runs the same build and verification with `dry_run` on by default (from `main`), so the packaging path can be checked without cutting a release or tag. The version is the workspace manifest bumped past the latest tag — ordinary runs only ever move the patch, so to ship a minor or major, bump `version` in the root `Cargo.toml` yourself and the pipeline takes it as-is.

## Repository rules

`main` is protected: no force-pushes, no deletions, signed commits, and green checks before a merge. `.github/workflows/ci.yml` is the single definition of green — rustfmt, arch checks, clippy, `cargo test --workspace`, `cargo deny check bans licenses sources`, the service end-to-end rig, the headless GUI smoke check, and the Windows/macOS `cross` and `gui-native` jobs. The required contexts live in the repository ruleset; adding or changing them is a maintainer settings action, not a workflow edit. The coverage and audit jobs are informational and never block.

Releases cut from `main` only, and only when the push touches the app itself (see the path list above). Each release mints its own version: the workspace manifest bumped past the latest tag, patch-only unless minor or major was raised in the root `Cargo.toml` by hand. The tag is pushed after the builds pass, so a failed run leaves nothing behind — and nothing is ever committed back: version bumps live only in the built artifacts.

## Issues, branches, and pull requests

Issues live on [GitHub](https://github.com/sequ-r/timetrack/issues); the [`gh` CLI](https://cli.github.com/) is how to work with them. A good issue states what you saw, what you expected, and how to reproduce it. Triage moves through five labels: `needs-triage`, `needs-info`, `ready-for-agent` / `ready-for-human`, `wontfix`.

Work happens on a branch named `<kind>/<what>` (`fix/…`, `feat/…`, `chore/…`) and lands through a pull request against `main`. One PR, one change; keep it small enough to review in one sitting.

Pull requests targeting `main` from repository collaborators (`OWNER` / `MEMBER` / `COLLABORATOR` on same-repo branches) with GitHub-verified signed commits, `dependabot[bot]` non-breaking updates (`semver-patch`, or `semver-minor` on `>=1.x`), and `github-actions[bot]` are squash-merged automatically by `.github/workflows/auto-merge.yml` (via `workflow_run` on `ci`) once all required CI checks pass. Fork PRs, unsigned commits, and Dependabot breaking updates (`0.x` minors, majors, and untyped SHA bumps) stay manual. Auto-merge requires the `AUTO_MERGE_TOKEN` repository secret (a fine-grained PAT scoped to `sequ-r/timetrack` with `Contents: Read and write` and `Pull requests: Read and write`) so merged commits trigger `release.yml` and satisfy the `main-branch-protection` ruleset.

Before opening the PR, run what CI runs (above): rustfmt, arch checks, clippy with `-D warnings`, the workspace tests, and the e2e / GUI rigs if you touched their area. Sign your commits.
