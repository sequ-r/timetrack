# Fuzz targets

TimeTrack's parser and wire-format fuzz targets (`cargo-fuzz` + `libfuzzer-sys`).
`fuzz/` is excluded from the Cargo workspace (`exclude = ["fuzz"]` in the root
`Cargo.toml`), so normal `cargo build`, `cargo test --workspace`, `cargo clippy`
and `cargo deny` never compile it or pull in `libfuzzer-sys`.

## Local runs

`cargo-fuzz` needs a nightly toolchain. Keep your global default on stable and
pass `+nightly` explicitly:

```sh
cargo install cargo-fuzz --locked
mkdir -p fuzz/corpus/ics_parse && cp fuzz/seeds/ics_parse/* fuzz/corpus/ics_parse/
cargo +nightly fuzz run ics_parse -- -max_total_time=60 -timeout=10 -rss_limit_mb=2048
```

Replace `ics_parse` with `csv_import` or `proto_frame` for the other targets:
`ics_parse` fuzzes the iCalendar (`.ics`) parser, `csv_import` fuzzes the CSV
export importer, and `proto_frame` fuzzes the local-socket length-prefixed JSON
frame decoder. Seeds live in `fuzz/seeds/<target>/`. Generated corpus units,
build output and crash artifacts are untracked via `fuzz/.gitignore`; crashes
are written to `fuzz/artifacts/<target>/`.

Note: `ics_parse` currently filters non-ASCII inputs with a documented comment in
`fuzz_targets/ics_parse.rs` because `ics.rs` has two pre-existing UTF-8
char-boundary slice panics (`prop_instant` and `UNTIL` date slices) on non-ASCII
values. Remove that guard once those are fixed.

## CI

`.github/workflows/fuzz.yml` runs on a weekly schedule (Monday 05:00 UTC, one
hour before the Monday 06:00 UTC audit job) and on manual dispatch
(`workflow_dispatch`, optional `seconds` input defaulting to 300 per target).
It never triggers on `push` or `pull_request`, is not a required status check,
and uploads `fuzz/artifacts/` on failure.
