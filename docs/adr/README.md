# Architecture Decision Records

Every durable decision gets a numbered record here, named `NNNN-kebab-title.md`. The `Status:` line inside each record is authoritative; this index is the map.

| ADR | Decision | Status | Area |
|---|---|---|---|
| [0001](0001-anchor-based-export-scope.md) | Anchor-based export scope | Accepted | Export |
| [0002](0002-started-at-wins-export-boundary.md) | Started-at-wins export boundary | Accepted | Export |
| [0003](0003-portal-save-dialog.md) | Portal save dialog, no filesystem widening | Accepted; superseded in part by 0004 (no Flatpak) | GUI / packaging |
| [0004](0004-appimage-packaging.md) | AppImage packaging, no Flatpak | Accepted | Packaging |
| [0005](0005-ci-gates-and-release.md) | CI is the only gate, and the release calls it | Accepted; updated by 0007 | CI / release |
| [0006](0006-appimage-self-update.md) | AppImage self-update, plus zsync metadata | Accepted | Packaging / update |
| [0007](0007-per-run-release-version.md) | Every pipeline run cuts its own version | Accepted | Release |
| [0008](0008-appimage-is-the-install.md) | The AppImage is the install | Accepted; scoped to Linux by 0013 | Packaging |
| [0009](0009-service-owns-the-timezone.md) | The service owns the timezone; the core owns parsing | Accepted | Time |
| [0010](0010-journal-and-changed-signal.md) | Append-only journal plus a Changed signal | Storage half superseded by 0014; Changed push stands over the socket (0013/0017) | Storage / IPC |
| [0011](0011-quick-add-per-desktop.md) | Quick-add per desktop: tray where watchers live, launcher actions on GNOME | Accepted | UX |
| [0012](0012-typed-dbus-interface.md) | A typed D-Bus interface, dual-served through the transition | Retired by 0017; typed contract survives on the socket | IPC |
| [0013](0013-multiplatform-local-socket-ipc.md) | Multiplatform desktop on local-socket IPC, not D-Bus | Accepted | IPC / platform |
| [0014](0014-sqlite-store.md) | Embedded SQLite store, auto-migrating the JSON history | Accepted | Storage |
| [0015](0015-external-readonly-sources.md) | Calendar and tasks are fetched read-only, never built in | Accepted; vendor APIs settled as do-not-build in 0019 | External sources |
| [0016](0016-cli-only-terminal-client.md) | The terminal client is one-shot CLI only; the TUI is removed | Accepted | CLI |
| [0017](0017-retire-dbus-service-transport.md) | The D-Bus service interfaces are retired | Accepted | IPC |
| [0018](0018-uuid-ids.md) | UUID identities with unique-prefix resolution | Accepted | Identity / storage |
| [0019](0019-no-vendor-calendar-apis.md) | No per-vendor calendar/task APIs; CalDAV remains the ceiling | Accepted | External sources |
| [0020](0020-one-person-folder-sync.md) | One-person sync over a user-held folder, snapshots plus last-writer-wins | Accepted and implemented (#171–#176) | Sync |

## Conventions

- Start with the `# Title` line, then a `Status:` line on its own paragraph. Statuses name the outcome (`accepted`, `retired by NNNN`, `superseded in part by NNNN`, `accepted and implemented`).
- Keep the decision record readable as history: when a later ADR changes part of it, leave the original text and annotate the `Status:` line with the superseding ADR instead of rewriting history.
- Add the record to the index table above in the same change.
- `scripts/check-docs.sh` enforces the `Status:` line and index entry.

### Minimal template

```markdown
# <Decision title>

Status: accepted | superseded in part by NNNN | retired by NNNN

## Context

What forced a decision.

## Decision

What was chosen, in present tense.

## Consequences

What becomes easier or harder, and what stays deliberately out.

## Considered Options

- **Option.** Rejected because…
```

Short records may keep the single-paragraph narrative form used by 0001–0004, provided the `Status:` line is present.
