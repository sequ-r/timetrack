# Documentation map

Where each kind of document lives and who it is for.

| Document | Kind | Audience |
|---|---|---|
| [`README.md`](../README.md) | User guide | People installing, running and recovering TimeTrack |
| [`docs/cli.md`](cli.md) | Reference (generated) | Terminal users and scripts; generated from the clap definitions |
| [`CONTRIBUTING.md`](../CONTRIBUTING.md) | Contributor guide | Building, testing, CI, releases, and PR workflow |
| [`REQUIREMENTS.md`](../REQUIREMENTS.md) | Specification | The agreed behaviour; §15 records what is built against it |
| [`GLOSSARY.md`](../GLOSSARY.md) | Vocabulary | Domain terms to use (and the synonyms to avoid) |
| [`docs/adr/`](adr/README.md) | Decision records | Why the architecture and product rules are what they are |
| [`docs/architecture.md`](architecture.md) | Architecture overview | Crate boundaries, IPC, storage, and the enforced rules |
| [`docs/design/`](design/text-input.md) | Design notes | Implementation findings behind specific slices (e.g. text input) |
| [`AGENTS.md`](../AGENTS.md) | Agent guide | Coding agents working in this repository |
| [`docs/agents/`](agents/domain.md) | Agent-tool configuration | How the engineering skills and triage tooling consume this repo's docs/issues; not project documentation |

## Rules of thumb

- User-facing behaviour goes in `README.md`; complete CLI syntax belongs in the generated `docs/cli.md`.
- Spec changes go in `REQUIREMENTS.md`; a durable design decision gets an ADR with a `Status:` line and an entry in [`docs/adr/README.md`](adr/README.md).
- `scripts/check-docs.sh` (run by CI through `scripts/check-arch.sh`) checks relative links and anchors, ADR status lines and index coverage, and a blocklist of retired phrases. The CLI reference is checked by a test in `timetrack-cli`.
