/* cli/tests.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

use super::*;
use crate::cmd::entries::{
    check_merge_ids, check_shorten_args, quick_add_ms, quick_add_notification,
};
use crate::cmd::projects::validate_project_name;
use crate::cmd::sources::{locator_has_userinfo, read_piped_secret};
use crate::cmd::sync::read_piped_pairing_code;
use crate::format::{
    confirmed, disp, emit_to, export_file_status, filtered_entries, find_entry, find_project,
    find_source, list_json, now_ms, parse_colour, parse_duration, parse_export_anchor,
    parse_export_scope, parse_when, pick_project, plan_import, read_piped_confirmation,
    refresh_lines, snapshot_tz, status_json,
};
use clap::CommandFactory;
use timetrack_proto::{EntryView, ProjectView, Snapshot};

#[test]
fn a_missing_service_is_explained_with_the_shared_hint() {
    // The guidance used to name a host `timetrack-service` binary and a
    // systemd unit -- neither exists any more: the service ships inside
    // the AppImage. The hint must name the image instead.
    let err = anyhow::Error::new(ClientError::NoService);
    let text = explain(err).to_string();
    assert_eq!(text, no_service_hint());
    assert!(
        text.contains("AppImage"),
        "the hint says how the service is started: {text}"
    );
}

#[test]
fn a_service_refusal_keeps_its_own_wording() {
    let err = anyhow::Error::new(ClientError::Service(
        timetrack_proto::ServiceError::UnknownExportScope("bogus".into()),
    ));
    assert_eq!(
        explain(err).to_string(),
        "unknown export scope 'bogus' (use week, month or all)"
    );
}

#[test]
fn stored_text_reaches_the_terminal_sanitized() {
    // #101: a legacy store can hold names the current rules refuse.
    // What the CLI prints — list labels via `disp`, and refusals via
    // `explain` — must carry no raw newline or escape sequence.
    assert_eq!(disp("Wo\nrk\u{1b}[31m"), "Wo rk [31m");
    let err = anyhow::Error::new(ClientError::Service(timetrack_proto::ServiceError::Rule(
        timetrack_core::RuleError::DuplicateProject("Evil\n\u{1b}[2J".into()),
    )));
    let text = explain(err).to_string();
    assert_eq!(text, "a project named 'Evil  [2J' already exists");
    assert!(!text.chars().any(|c| c.is_control()));
}

#[test]
fn the_quick_add_notification_names_project_duration_and_undo() {
    // #105: a launcher action has no stdout, so the notification is
    // the only proof of what landed where.
    let (summary, body) = quick_add_notification("Work", 15 * 60_000, "e7");
    assert_eq!(summary, "Added 15m to Work");
    assert_eq!(body, "Undo with: timetrack undo e7");
}

#[test]
fn a_snapshot_without_a_usable_zone_is_an_error_not_a_guess() {
    // #102: an old service sends no zone name. The CLI must refuse to
    // parse typed times against it rather than fall back to the
    // snapshot's fixed offset (or UTC) and bucket differently from
    // the service's totals.
    let mut snap = Snapshot::default();
    let err = snapshot_tz(&snap).unwrap_err().to_string();
    assert!(err.contains("did not report a timezone"), "got: {err}");
    snap.tz = "Europe/Romeo".into();
    assert!(snapshot_tz(&snap).is_err());
    snap.tz = "Europe/Rome".into();
    assert_eq!(snapshot_tz(&snap).unwrap().name(), "Europe/Rome");
}

#[test]
fn durations_parse_with_units() {
    assert_eq!(parse_duration("30m").unwrap(), 1_800_000);
    assert_eq!(parse_duration("1h").unwrap(), 3_600_000);
    assert_eq!(parse_duration("45s").unwrap(), 45_000);
    assert_eq!(parse_duration("1h30m").unwrap(), 5_400_000);
}

#[test]
fn durations_are_case_insensitive() {
    assert_eq!(parse_duration("30M").unwrap(), 1_800_000);
    assert_eq!(parse_duration("1H").unwrap(), 3_600_000);
}

#[test]
fn a_bare_number_reads_as_minutes() {
    // `timetrack duration -f 30` almost certainly means 30 minutes.
    assert_eq!(parse_duration("30").unwrap(), 1_800_000);
}

#[test]
fn zero_and_negative_durations_are_refused() {
    assert!(parse_duration("0m").is_err());
    assert!(parse_duration("0").is_err());
}

#[test]
fn a_unitless_string_is_refused() {
    assert!(parse_duration("soon").is_err());
    assert!(parse_duration("").is_err());
}

#[test]
fn an_unknown_unit_is_named_in_the_error() {
    let e = parse_duration("30d").unwrap_err().to_string();
    assert!(e.contains('d'), "should name the bad unit: {e}");
}

#[test]
fn confirmations_accept_y_variants_and_reject_the_rest() {
    for yes in ["y", "Y", "yes", "YES", "  y  "] {
        assert!(confirmed(yes), "{yes:?} should confirm");
    }
    for no in ["", "n", "no", "yess", "1", "cancel"] {
        assert!(!confirmed(no), "{no:?} should cancel");
    }
}

#[test]
fn colours_parse_as_rrggbb_hex() {
    assert_eq!(parse_colour("2ea043").unwrap(), 0x2ea043);
    assert_eq!(parse_colour("#2EA043").unwrap(), 0x2ea043);
    assert_eq!(parse_colour("  ff0000  ").unwrap(), 0xff0000);
}

#[test]
fn bad_colours_name_the_problem() {
    for bad in ["", "red", "12345", "1234567", "zzzzzz", "#12 34"] {
        let e = parse_colour(bad).unwrap_err().to_string();
        assert!(e.contains("RRGGBB"), "{bad:?} should say RRGGBB: {e}");
    }
}

#[test]
fn minutes_ago_parses_relative_to_now() {
    let before = now_ms();
    let t = parse_when("-90", "start", &timetrack_core::Tz::utc()).unwrap();
    let after = now_ms();
    // 90 minutes before, give or take the time the call itself took.
    assert!(
        (before - 5_400_001..=after - 5_399_999).contains(&t),
        "got {t}"
    );
}

#[test]
fn minutes_from_now_parses_forward() {
    let before = now_ms();
    let t = parse_when("30", "start", &timetrack_core::Tz::utc()).unwrap();
    assert!((before + 1_800_000..=now_ms() + 1_800_000).contains(&t));
}

#[test]
fn a_wall_clock_time_lands_today() {
    let t = parse_when("09:30", "start", &timetrack_core::Tz::utc()).unwrap();
    let day = 86_400_000;
    let today = now_ms().div_euclid(day) * day;
    assert!(
        t >= today && t < today + day,
        "09:30 should fall inside today"
    );
    // And specifically at 9h30m past the anchor day.
    let offset_in_day = t - today;
    assert!(
        (6 * 3_600_000..=11 * 3_600_000).contains(&offset_in_day),
        "09:30 should be mid-morning, got {}ms into the day",
        offset_in_day
    );
}

#[test]
fn a_wall_clock_time_is_local_not_utc() {
    // UTC+2: anchoring on UTC midnight would put 00:30 two hours out and
    // could bucket the entry on the wrong local day.
    let tz = timetrack_core::Tz::fixed_ms(2 * 3_600_000);
    let t = parse_when("00:30", "start", &tz).unwrap();
    assert_eq!(timetrack_core::format_local_hm(t, &tz), "00:30");
    assert_eq!(tz.day_of(t), tz.day_of(now_ms()));
}

#[test]
fn impossible_times_are_refused() {
    let utc = timetrack_core::Tz::utc();
    assert!(parse_when("25:00", "start", &utc).is_err());
    assert!(parse_when("09:70", "start", &utc).is_err());
    assert!(parse_when("nonsense", "start", &utc).is_err());
    assert!(parse_when("", "start", &utc).is_err());
}

#[test]
fn the_error_names_the_field() {
    // "start" vs "end" matters: a user who typed the wrong one should be
    // told which argument to look at.
    assert!(
        parse_when("99:99", "end", &timetrack_core::Tz::utc())
            .unwrap_err()
            .to_string()
            .contains("end")
    );
}

#[test]
fn blank_project_names_are_refused_before_the_bus() {
    // `timetrack project "  "` used to reach the service and come back
    // as a duplicate-project refusal; rename already refused locally.
    for blank in ["", "   ", "\t\n"] {
        let err = validate_project_name(blank).unwrap_err();
        assert_eq!(
            err.downcast_ref::<timetrack_core::RuleError>(),
            Some(&timetrack_core::RuleError::BlankProjectName),
            "blank project name {blank:?} should preserve the core rule error"
        );
        assert_eq!(
            err.to_string(),
            timetrack_core::RuleError::BlankProjectName.to_string()
        );
    }
    assert!(validate_project_name("Work").is_ok());
    assert!(validate_project_name("  Work  ").is_ok());
}

#[test]
fn the_command_line_parses() {
    // The subcommand surface is the CLI's real API; a rename that breaks
    // someone's alias should fail here, not at runtime.
    use clap::CommandFactory;
    Cli::command().debug_assert();
}

#[test]
fn add_command_help_uses_glossary_entry_wording() {
    use clap::CommandFactory;
    let mut cmd = Cli::command();
    let add = cmd
        .find_subcommand_mut("add")
        .expect("add subcommand must exist");
    let help = add.render_long_help().to_string();
    assert!(
        help.contains("Start of the entry"),
        "expected GLOSSARY wording 'Start of the entry' in add help, got:\n{help}"
    );
}

#[test]
fn delete_project_takes_one_positional_project() {
    // `timetrack delete-project p2`: one positional argument, the project
    // id or its name.
    use clap::CommandFactory;
    let cli = Cli::try_parse_from(["timetrack", "delete-project", "p2"])
        .expect("delete-project args must parse");
    match cli.command {
        Some(Command::DeleteProject { id }) => assert_eq!(id, "p2"),
        other => panic!("expected delete-project, got {other:?}"),
    }
    // Spelled with a dash, like every other multi-word subcommand.
    assert!(
        Cli::command()
            .get_subcommands()
            .any(|c| c.get_name() == "delete-project"),
        "the subcommand must be called delete-project"
    );
    // And it needs a project: clap refuses the missing argument, not the
    // service.
    assert!(Cli::try_parse_from(["timetrack", "delete-project"]).is_err());
}

#[test]
fn the_credential_secret_is_never_an_argument() {
    // #149: `source-set-credential` takes an id and an optional
    // (non-secret) username; the secret arrives via prompt or stdin,
    // so it can never appear in argv, shell history, or `ps`.
    use clap::CommandFactory;
    let set = Cli::command()
        .get_subcommands()
        .find(|c| c.get_name() == "source-set-credential")
        .expect("source-set-credential must exist")
        .clone();
    for arg in set.get_arguments() {
        let id = arg.get_id();
        assert!(
            id != "password" && id != "secret",
            "the secret must not be an argument: {id}"
        );
    }
    let cli = Cli::try_parse_from(["timetrack", "source-set-credential", "src-1"])
        .expect("id-only must parse");
    assert!(matches!(
        cli.command,
        Some(Command::SourceSetCredential { .. })
    ));
    assert!(Cli::try_parse_from(["timetrack", "source-remove-credential", "src-1"]).is_ok());
    assert!(Cli::try_parse_from(["timetrack", "source-remove", "src-1"]).is_ok());
}

#[test]
fn locator_userinfo_detection_matches_the_service_rule() {
    assert!(locator_has_userinfo("https://alice@cal.test/u/"));
    assert!(locator_has_userinfo("http://alice@127.0.0.1:8080/cal/"));
    assert!(!locator_has_userinfo("https://cal.test/u/"));
    // An @ in the path is not userinfo.
    assert!(!locator_has_userinfo("https://cal.test/a@b.ics"));
    // A password is not a username either (the service refuses it).
    assert!(!locator_has_userinfo("https://alice:s3cr3t@cal.test/u/"));
    assert!(!locator_has_userinfo("/tmp/cal.ics"));
}

#[test]
fn piped_secrets_read_one_line_verbatim() {
    use std::io::BufReader;
    let mut piped = BufReader::new("s3cr3t\nignored-rest\n".as_bytes());
    assert_eq!(read_piped_secret(&mut piped).unwrap(), "s3cr3t");
    // CRLF trims; a password's own spaces stay significant.
    let mut piped = BufReader::new("  padded  \r\n".as_bytes());
    assert_eq!(read_piped_secret(&mut piped).unwrap(), "  padded  ");
    // Empty stdin refuses instead of storing an empty secret.
    let mut piped = BufReader::new("".as_bytes());
    assert!(read_piped_secret(&mut piped).is_err());
    let mut piped = BufReader::new("\n".as_bytes());
    assert!(read_piped_secret(&mut piped).is_err());
}

#[test]
fn quick_minutes_are_checked_before_the_bucket_whitelist() {
    // #98: the buckets still map, everything else refuses — including
    // values whose `minutes * 60_000` overflows i64 outright.
    assert_eq!(quick_add_ms(5), Some(300_000));
    assert_eq!(quick_add_ms(60), Some(3_600_000));
    assert_eq!(quick_add_ms(7), None);
    assert_eq!(quick_add_ms(0), None);
    assert_eq!(quick_add_ms(-5), None);
    assert_eq!(quick_add_ms(i64::MAX), None);
    assert_eq!(quick_add_ms(i64::MIN), None);
}

#[test]
fn project_command_rejects_blank_names_with_the_core_rule_error() {
    let cli = Cli::try_parse_from(["timetrack", "project", " \t "])
        .expect("project args must parse so the rule can reject the name");
    let Some(Command::Project { name }) = cli.command else {
        panic!("expected project command");
    };

    let err = validate_project_name(&name).unwrap_err();
    assert_eq!(
        err.downcast_ref::<timetrack_core::RuleError>(),
        Some(&timetrack_core::RuleError::BlankProjectName)
    );
}

#[test]
fn export_accepts_scope_at_and_out() {
    // `timetrack export --scope week --at <day> --out <file>`: the chosen
    // export surface (spec #19, ticket #24).
    let cli = Cli::try_parse_from([
        "timetrack",
        "export",
        "--scope",
        "week",
        "--at",
        "2026-10-12",
    ])
    .expect("export args must parse");
    match cli.command {
        Some(Command::Export { scope, at, out, .. }) => {
            assert_eq!(scope, "week");
            assert_eq!(at.as_deref(), Some("2026-10-12"));
            assert!(out.is_none());
        }
        other => panic!("expected export, got {other:?}"),
    }
    let cli = Cli::try_parse_from([
        "timetrack",
        "export",
        "--scope",
        "month",
        "--at",
        "2026-09-15",
        "--out",
        "/tmp/x.csv",
    ])
    .expect("export --out must parse");
    match cli.command {
        Some(Command::Export { scope, at, out, .. }) => {
            assert_eq!(scope, "month");
            assert_eq!(at.as_deref(), Some("2026-09-15"));
            assert_eq!(
                out,
                Some(std::path::PathBuf::from("/tmp/x.csv")),
                "explicit file lands where the caller says"
            );
        }
        other => panic!("expected export, got {other:?}"),
    }
}

#[test]
fn export_old_scope_spellings_keep_working() {
    // `ExportScope::parse` is the single spelling table; the CLI must not
    // narrow it (compat per ADR-0001).
    for ok in [
        "week",
        "this-week",
        "current-week",
        "month",
        "this-month",
        "current-month",
        "all",
        "all-time",
    ] {
        assert!(parse_export_scope(ok).is_ok(), "{ok:?} must keep working");
    }
}

#[test]
fn export_bad_scope_is_refused_with_the_service_wording() {
    // Same sentence the service uses, so scripts match one string.
    let e = parse_export_scope("bogus").unwrap_err().to_string();
    assert!(
        e.contains("unknown export scope 'bogus'"),
        "must name the scope, got: {e}"
    );
    assert!(
        e.contains("week, month or all"),
        "must name the choices: {e}"
    );
}

#[test]
fn export_anchor_day_resolves_to_local_midday() {
    // 2026-10-12 at midday UTC, the independent literal from the core
    // anchor tests (ticket #20 pins the same instant).
    let anchor = parse_export_anchor("2026-10-12", &timetrack_core::Tz::utc()).unwrap();
    assert_eq!(anchor, 1_791_806_400_000);
    assert_eq!(
        timetrack_core::format_local_hm(anchor, &timetrack_core::Tz::utc()),
        "12:00"
    );
}

#[test]
fn export_bad_anchor_names_the_value() {
    for bad in ["2026-13-01", "not-a-day"] {
        let e = parse_export_anchor(bad, &timetrack_core::Tz::utc())
            .unwrap_err()
            .to_string();
        assert!(e.contains(bad), "{bad:?} must name the value: {e}");
    }
}

#[test]
fn entry_moments_refuse_calendar_days() {
    // Regression: days leaked into every moment field, so `add -S
    // 2026-10-12` parsed as midday instead of refusing. Days belong to
    // `--at` only; entry moments keep main-branch behaviour.
    let utc = timetrack_core::Tz::utc();
    for what in ["start", "end", "at"] {
        let e = parse_when("2026-10-12", what, &utc)
            .unwrap_err()
            .to_string();
        assert!(e.contains(what), "must name the field: {e}");
        assert!(e.contains("2026-10-12"), "must name the value: {e}");
    }
}

#[test]
fn export_anchor_accepts_days_and_moments() {
    // `--at` is the one path that accepts both: days via the anchor
    // parser, moments via the shared moment parser.
    let utc = timetrack_core::Tz::utc();
    assert_eq!(
        parse_export_anchor("2026-10-12", &utc).unwrap(),
        1_791_806_400_000
    );
    assert!(parse_export_anchor("now", &utc).is_ok());
    assert!(parse_export_anchor("-90", &utc).is_ok());
    assert!(parse_export_anchor("09:30", &utc).is_ok());
}

#[test]
fn file_status_names_count_scope_period_and_name() {
    // Spec: the `--out` status names entry count, scope, period id and
    // file base name in the shared core wording — never bare
    // `exported to {path}`.
    let csv = format!(
        "{}\na,p1,x,2026-10-06T12:00:00,2026-10-06T13:00:00,01:00:00,60,manual,\nb,p1,y,2026-10-07T12:00:00,2026-10-07T13:00:00,01:00:00,60,manual,\n",
        timetrack_core::CSV_HEADER
    );
    assert_eq!(
        export_file_status(
            &csv,
            timetrack_core::ExportScope::Week,
            "2026-W41",
            std::path::Path::new("/tmp/timetrack-export-week-2026-W41.csv"),
        ),
        "exported 2 entries (week 2026-W41) to timetrack-export-week-2026-W41.csv"
    );
    assert_eq!(
        export_file_status(
            &csv,
            timetrack_core::ExportScope::All,
            "all time",
            std::path::Path::new("/tmp/timetrack-export-all.csv"),
        ),
        "exported 2 entries (all time) to timetrack-export-all.csv"
    );
    // Header alone counts zero.
    assert_eq!(
        export_file_status(
            timetrack_core::CSV_HEADER,
            timetrack_core::ExportScope::Month,
            "2026-09",
            std::path::Path::new("timetrack-export-month-2026-09.csv"),
        ),
        "exported 0 entries (month 2026-09) to timetrack-export-month-2026-09.csv"
    );
}

#[test]
fn bare_timetrack_defaults_to_status_and_tui_is_gone() {
    // §18: the terminal client is one-shot only. Bare `timetrack` is
    // the between-commands glance (status), and `tui` refuses.
    let cli = Cli::try_parse_from(["timetrack"]).expect("bare timetrack parses");
    assert!(matches!(
        cli.command_or_status(),
        Command::Status { json: false }
    ));
    assert!(Cli::try_parse_from(["timetrack", "tui"]).is_err());
    use clap::CommandFactory;
    assert!(
        Cli::command()
            .get_subcommands()
            .all(|c| c.get_name() != "tui"),
        "no tui subcommand may remain"
    );
}

#[test]
fn status_and_list_accept_json_flags() {
    let cli = Cli::try_parse_from(["timetrack", "status", "--json"]).unwrap();
    assert!(matches!(cli.command, Some(Command::Status { json: true })));
    let cli = Cli::try_parse_from(["timetrack", "list", "--json", "-l", "3"]).unwrap();
    assert!(matches!(
        cli.command,
        Some(Command::List {
            limit: 3,
            json: true,
            search: None
        })
    ));
}

#[test]
fn status_json_carries_week_month_and_all_time_totals() {
    let mut snap = Snapshot::default();
    snap.week.total_ms = 3_600_000;
    snap.week.entry_count = 2;
    snap.month.total_ms = 7_200_000;
    snap.total_ms = 10_800_000;
    let v: serde_json::Value = serde_json::from_str(&status_json(&snap)).unwrap();
    assert_eq!(v["week"]["total_ms"], 3_600_000);
    assert_eq!(v["week"]["entry_count"], 2);
    assert_eq!(v["month"]["total_ms"], 7_200_000);
    assert_eq!(v["total_ms"], 10_800_000);
}

#[test]
fn search_filters_by_description_project_and_note_case_insensitively() {
    // #131: client-side over the snapshot; totals stay unfiltered
    // because only the list rendering narrows.
    let mut snap = Snapshot::default();
    snap.projects.push(timetrack_proto::ProjectView {
        id: "p1".into(),
        name: "Deep Work".into(),
        colour: None,
        archived: false,
    });
    for (id, desc, note) in [
        ("e0", "Review PR", None),
        ("e1", "groceries", Some("weekly")),
        ("e2", "misc", None),
    ] {
        snap.entries.push(timetrack_proto::EntryView {
            id: id.into(),
            project_id: "p1".into(),
            description: desc.into(),
            started_at: 0,
            ended_at: 60_000,
            source: timetrack_proto::EntrySource::Manual,
            note: note.map(str::to_string),
        });
    }
    let ids = |q: &str| -> Vec<String> {
        filtered_entries(&snap, Some(q))
            .iter()
            .map(|e| e.id.clone())
            .collect()
    };
    assert_eq!(ids("review"), ["e0"]);
    assert_eq!(ids("DEEP"), ["e0", "e1", "e2"], "project name matches");
    assert_eq!(ids("Weekly"), ["e1"], "note matches");
    assert!(ids("absent").is_empty());
    assert_eq!(filtered_entries(&snap, None).len(), 3);
    let cli = Cli::try_parse_from(["timetrack", "list", "--search", "review"]).unwrap();
    assert!(matches!(
        cli.command,
        Some(Command::List {
            search: Some(ref s),
            ..
        }) if s == "review"
    ));
}

#[test]
fn import_plans_only_missing_entries_and_projects() {
    // #132: match projects by name, skip rows already present (same
    // project, interval and description), including repeats inside
    // the file itself.
    let mut snap = Snapshot::default();
    snap.projects.push(timetrack_proto::ProjectView {
        id: "p1".into(),
        name: "Work".into(),
        colour: None,
        archived: false,
    });
    snap.entries.push(timetrack_proto::EntryView {
        id: "e1".into(),
        project_id: "p1".into(),
        description: "kept".into(),
        // Sub-second parts the export never carried: dedupe must
        // still recognise this entry in its own export.
        started_at: 1_500,
        ended_at: 61_500,
        source: timetrack_proto::EntrySource::Manual,
        note: None,
    });
    let row = |project: &str, desc: &str, a: i64, b: i64| timetrack_core::ImportedEntry {
        project: project.into(),
        description: desc.into(),
        started_at: a,
        ended_at: b,
        source: timetrack_core::EntrySource::Manual,
        note: None,
    };
    let rows = vec![
        row("work", "kept", 1_000, 61_000), // already there (case aside)
        row("Work", "new", 2_000, 62_000),
        row("Work", "new", 2_000, 62_000), // repeat inside the file
        row("Home", "x", 3_000, 63_000),
    ];
    let plan = plan_import(&snap.projects, &snap.entries, &rows);
    assert_eq!(plan.new_projects, ["Home"]);
    assert_eq!(plan.skipped, 2);
    assert_eq!(plan.to_add.len(), 2);
    assert_eq!(plan.to_add[0].1.description, "new");
    assert_eq!(plan.to_add[1].0, "Home");
    let cli = Cli::try_parse_from(["timetrack", "import", "old.csv", "--dry-run"]).unwrap();
    assert!(matches!(
        cli.command,
        Some(Command::Import { dry_run: true, .. })
    ));
}

#[test]
fn source_commands_parse() {
    let cli = Cli::try_parse_from(["timetrack", "source-add", "cal.ics", "-p", "Work"]).unwrap();
    assert!(matches!(cli.command, Some(Command::SourceAdd { .. })));
    let cli = Cli::try_parse_from(["timetrack", "confirm", "sg-1"]).unwrap();
    assert!(matches!(
        cli.command,
        Some(Command::Confirm { ref id, .. }) if id == "sg-1"
    ));
    let cli = Cli::try_parse_from(["timetrack", "suggestions", "--json"]).unwrap();
    assert!(matches!(
        cli.command,
        Some(Command::Suggestions { json: true })
    ));
    // #150: discovery takes an endpoint, an optional lending source,
    // and an optional JSON switch.
    let cli = Cli::try_parse_from([
        "timetrack",
        "source-discover",
        "https://cal.test/",
        "--source",
        "src-1",
        "--json",
    ])
    .unwrap();
    assert!(matches!(
        cli.command,
        Some(Command::SourceDiscover { json: true, .. })
    ));
    let cli = Cli::try_parse_from(["timetrack", "source-discover", "https://cal.test/"]).unwrap();
    assert!(matches!(
        cli.command,
        Some(Command::SourceDiscover {
            source: None,
            json: false,
            ..
        })
    ));
    // #153: update takes an id plus optional new values; setting
    // and clearing the mapping together is refused by clap.
    let cli = Cli::try_parse_from([
        "timetrack",
        "source-update",
        "src-1",
        "--kind",
        "caldav",
        "--locator",
        "https://cal.test/u/",
        "-p",
        "Work",
        "--label",
        "Cal",
    ])
    .unwrap();
    assert!(matches!(
        cli.command,
        Some(Command::SourceUpdate {
            clear_project: false,
            ..
        })
    ));
    let cli =
        Cli::try_parse_from(["timetrack", "source-update", "src-1", "--clear-project"]).unwrap();
    assert!(matches!(
        cli.command,
        Some(Command::SourceUpdate {
            project: None,
            clear_project: true,
            ..
        })
    ));
    assert!(
        Cli::try_parse_from([
            "timetrack",
            "source-update",
            "src-1",
            "-p",
            "Work",
            "--clear-project",
        ])
        .is_err(),
        "setting and clearing the mapping conflict"
    );
}

#[test]
fn list_json_respects_the_limit_and_names_entries() {
    let mut snap = Snapshot::default();
    for i in 0..3 {
        snap.entries.push(timetrack_proto::EntryView {
            id: format!("e{i}"),
            project_id: "p1".into(),
            description: format!("task {i}"),
            started_at: i * 60_000,
            ended_at: i * 60_000 + 30_000,
            source: timetrack_proto::EntrySource::Manual,
            note: None,
        });
    }
    let v: serde_json::Value = serde_json::from_str(&list_json(&snap, 2, None)).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 2);
    assert_eq!(v[0]["id"], "e0");
    assert_eq!(v[0]["description"], "task 0");
    assert_eq!(v[1]["id"], "e1");
}

/// A snapshot with ambiguous and unique id prefixes (ADR 0018).
fn prefixed_snapshot() -> Snapshot {
    let mut snap = Snapshot::default();
    for (id, name, archived) in [
        ("aaaaaaaa-0000-4000-8000-000000000001", "Work", false),
        ("aaaaaaaa-0000-4000-8000-000000000002", "Home", false),
        ("cccccccc-0000-4000-8000-000000000001", "Solo", false),
        ("dddddddd-0000-4000-8000-000000000001", "Old", true),
    ] {
        snap.projects.push(timetrack_proto::ProjectView {
            id: id.into(),
            name: name.into(),
            colour: None,
            archived,
        });
    }
    for (id, project_id) in [
        (
            "bbbbbbbb-0000-4000-8000-000000000001",
            "aaaaaaaa-0000-4000-8000-000000000001",
        ),
        (
            "bbbbbbbb-0000-4000-8000-000000000002",
            "aaaaaaaa-0000-4000-8000-000000000002",
        ),
        (
            "eeeeeeee-0000-4000-8000-000000000001",
            "cccccccc-0000-4000-8000-000000000001",
        ),
    ] {
        snap.entries.push(timetrack_proto::EntryView {
            id: id.into(),
            project_id: project_id.into(),
            description: String::new(),
            started_at: 0,
            ended_at: 1,
            source: timetrack_proto::EntrySource::Manual,
            note: None,
        });
    }
    snap
}

#[test]
fn find_entry_resolves_exact_then_unique_prefix() {
    let snap = prefixed_snapshot();
    assert_eq!(
        find_entry(&snap, "eeeeeeee-0000-4000-8000-000000000001")
            .unwrap()
            .id,
        "eeeeeeee-0000-4000-8000-000000000001"
    );
    assert_eq!(
        find_entry(&snap, "eeeeeeee").unwrap().id,
        "eeeeeeee-0000-4000-8000-000000000001"
    );
    assert_eq!(
        find_entry(&snap, "bbbbbbbb").unwrap_err().to_string(),
        "ambiguous entry id prefix 'bbbbbbbb'"
    );
    assert_eq!(
        find_entry(&snap, "nope").unwrap_err().to_string(),
        "no entry with id 'nope'"
    );
    assert_eq!(
        find_entry(&snap, "").unwrap_err().to_string(),
        "no entry with id ''",
        "empty never resolves"
    );
}

#[test]
fn find_project_prefers_exact_then_name_then_prefix() {
    let snap = prefixed_snapshot();
    // Exact id first.
    assert_eq!(
        find_project(&snap, "aaaaaaaa-0000-4000-8000-000000000002")
            .unwrap()
            .name,
        "Home"
    );
    // Name second, case-insensitively, archived included.
    assert_eq!(find_project(&snap, "work").unwrap().name, "Work");
    assert_eq!(find_project(&snap, "OLD").unwrap().name, "Old");
    // Unique prefix third.
    assert_eq!(find_project(&snap, "cccccccc").unwrap().name, "Solo");
    // Ambiguous and unknown refuse in the service's words.
    assert_eq!(
        find_project(&snap, "aaaaaaaa").unwrap_err().to_string(),
        "ambiguous project id prefix 'aaaaaaaa'"
    );
    assert_eq!(
        find_project(&snap, "nope").unwrap_err().to_string(),
        "no project with id 'nope'"
    );
}

#[test]
fn find_source_resolves_exact_then_unique_prefix() {
    let sources = vec![
        timetrack_proto::SourceView {
            id: "aaaaaaaa-0000-4000-8000-000000000001".into(),
            kind: "ics_file".into(),
            locator: "/tmp/a.ics".into(),
            project_id: None,
            label: "A".into(),
            has_credential: false,
            username: None,
        },
        timetrack_proto::SourceView {
            id: "aaaaaaaa-0000-4000-8000-000000000002".into(),
            kind: "ics_file".into(),
            locator: "/tmp/b.ics".into(),
            project_id: None,
            label: "B".into(),
            has_credential: false,
            username: None,
        },
        timetrack_proto::SourceView {
            id: "cccccccc-0000-4000-8000-000000000001".into(),
            kind: "caldav".into(),
            locator: "https://cal.test/c/".into(),
            project_id: None,
            label: "C".into(),
            has_credential: false,
            username: None,
        },
    ];
    assert_eq!(
        find_source(&sources, "aaaaaaaa-0000-4000-8000-000000000002")
            .unwrap()
            .label,
        "B"
    );
    assert_eq!(find_source(&sources, "cccccccc").unwrap().label, "C");
    assert_eq!(
        find_source(&sources, "aaaaaaaa").unwrap_err().to_string(),
        "ambiguous source id prefix 'aaaaaaaa'"
    );
    assert_eq!(
        find_source(&sources, "nope").unwrap_err().to_string(),
        "no external source with id 'nope'"
    );
    assert_eq!(
        find_source(&sources, "").unwrap_err().to_string(),
        "no external source with id ''"
    );
}

#[test]
fn pick_project_offers_active_ids_names_and_prefixes() {
    let snap = prefixed_snapshot();
    // Exact, name, and unique prefix all resolve to the id.
    assert_eq!(
        pick_project(&snap, Some("cccccccc-0000-4000-8000-000000000001")).unwrap(),
        "cccccccc-0000-4000-8000-000000000001"
    );
    assert_eq!(
        pick_project(&snap, Some("home")).unwrap(),
        "aaaaaaaa-0000-4000-8000-000000000002"
    );
    assert_eq!(
        pick_project(&snap, Some("cccccccc")).unwrap(),
        "cccccccc-0000-4000-8000-000000000001"
    );
    // Archived projects are not candidates, even by exact id.
    assert!(pick_project(&snap, Some("dddddddd-0000-4000-8000-000000000001")).is_err());
    assert!(pick_project(&snap, Some("Old")).is_err());
    // Ambiguity is named; the unknown wording is unchanged.
    assert_eq!(
        pick_project(&snap, Some("aaaaaaaa"))
            .unwrap_err()
            .to_string(),
        "ambiguous project id prefix 'aaaaaaaa'"
    );
    let err = pick_project(&snap, Some("nope")).unwrap_err().to_string();
    assert!(err.contains("no active project named 'nope'"), "got: {err}");
    // No request still defaults to the first active project.
    assert_eq!(
        pick_project(&snap, None).unwrap(),
        "aaaaaaaa-0000-4000-8000-000000000001"
    );
}

#[test]
fn service_refusals_print_once_not_three_times() {
    // A refusal nests three deep (`ClientError::Service` →
    // `ServiceError::Rule` → the rule) with the same wording at every
    // layer, so `timetrack undo <manual-entry-id>` rendered `Error`
    // plus `Caused by` 0 and 1 identically. `explain` flattens that.
    let err = anyhow::Error::new(ClientError::Service(timetrack_proto::ServiceError::Rule(
        timetrack_core::RuleError::NotQuickAdd("e1".into()),
    )));
    let explained = explain(err);
    assert_eq!(
        explained.to_string(),
        "entry 'e1' was not created by a quick add, so it cannot be undone"
    );
    let debug = format!("{explained:?}");
    assert!(
        !debug.contains("Caused by"),
        "a refusal must print once, got: {debug}"
    );
}

#[test]
fn shorten_with_no_endpoint_refuses() {
    let err = check_shorten_args(&None, &None).unwrap_err().to_string();
    assert!(
        err.contains("--start") && err.contains("--end"),
        "the refusal must name the flags: {err}"
    );
    assert!(check_shorten_args(&Some("09:00".into()), &None).is_ok());
    assert!(check_shorten_args(&None, &Some("10:00".into())).is_ok());
}

#[test]
fn merge_with_fewer_than_two_entries_refuses_up_front() {
    // The service's arity refusal names a `<need two entries>`
    // sentinel id; the CLI refuses first, naming the count.
    let err = check_merge_ids(&["e1".to_string()])
        .unwrap_err()
        .to_string();
    assert!(err.contains("need two") && err.contains('1'), "got: {err}");
    assert!(check_merge_ids(&["e1".into(), "e2".into()]).is_ok());
}

#[test]
fn piped_merge_confirmations_follow_the_same_yes_rule() {
    use std::io::BufReader;
    for yes in ["y\n", "YES\n", "  yes  \n"] {
        assert!(
            read_piped_confirmation(&mut BufReader::new(yes.as_bytes())).unwrap(),
            "{yes:?} should confirm"
        );
    }
    for no in ["n\n", "no\n", "yess\n"] {
        assert!(
            !read_piped_confirmation(&mut BufReader::new(no.as_bytes())).unwrap(),
            "{no:?} should cancel"
        );
    }
    // EOF (an empty pipe) refuses instead of hanging or merging.
    assert!(!read_piped_confirmation(&mut BufReader::new("".as_bytes())).unwrap());
}

#[test]
fn emit_to_writes_lines_and_reports_broken_pipe() {
    struct FailPipe(std::io::ErrorKind);
    impl std::io::Write for FailPipe {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(self.0, "gone"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    // The writer `emit` relies on: lines end with a newline …
    let mut ok = Vec::new();
    emit_to(&mut ok, "hi").unwrap();
    assert_eq!(ok, b"hi\n");
    // … and a closed pipe surfaces as `BrokenPipe` (mapped to exit 0
    // by `emit`), while other failures stay distinct (still a panic).
    let err = emit_to(&mut FailPipe(std::io::ErrorKind::BrokenPipe), "hi").unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe);
    let err = emit_to(&mut FailPipe(std::io::ErrorKind::PermissionDenied), "hi").unwrap_err();
    assert_ne!(err.kind(), std::io::ErrorKind::BrokenPipe);
}

#[test]
fn sync_subcommands_parse_and_read_piped_code() {
    let enable = Cli::try_parse_from(["timetrack", "sync", "enable", "/tmp/sync"]).unwrap();
    assert!(matches!(
        enable.command,
        Some(Command::Sync {
            action: SyncCommand::Enable { join: false, .. }
        })
    ));
    // Joining never takes the pairing code on argv (only --join flag).
    assert!(
        Cli::try_parse_from(["timetrack", "sync", "enable", "/tmp/sync", "--join", "CODE"])
            .is_err()
    );
    let join = Cli::try_parse_from(["timetrack", "sync", "enable", "/tmp/sync", "--join"]).unwrap();
    assert!(matches!(
        join.command,
        Some(Command::Sync {
            action: SyncCommand::Enable { join: true, .. }
        })
    ));
    assert!(Cli::try_parse_from(["timetrack", "sync", "status", "--json"]).is_ok());
    assert!(Cli::try_parse_from(["timetrack", "sync", "now"]).is_ok());
    assert!(Cli::try_parse_from(["timetrack", "sync", "unpair", "--delete-file"]).is_ok());
    assert!(Cli::try_parse_from(["timetrack", "sync", "show-code"]).is_ok());
    assert!(Cli::try_parse_from(["timetrack", "sync", "rotate-key"]).is_ok());
    assert!(Cli::try_parse_from(["timetrack", "sync", "conflicts", "--all"]).is_ok());
    assert!(Cli::try_parse_from(["timetrack", "sync", "restore", "c1"]).is_ok());
    assert!(Cli::try_parse_from(["timetrack", "sync", "repair", "--json"]).is_ok());

    use std::io::BufReader;
    let mut piped = BufReader::new("  ABCD-EFGH  \r\nignored\n".as_bytes());
    assert_eq!(read_piped_pairing_code(&mut piped).unwrap(), "ABCD-EFGH");
    assert!(read_piped_pairing_code(&mut BufReader::new("   \n".as_bytes())).is_err());

    let status = timetrack_proto::SyncStatusView {
        enabled: true,
        device_id: "0123456789abcdef0123456789abcdef".into(),
        folder: Some("/tmp/sync".into()),
        has_key: true,
        merged_through: 100,
        compacted_through: 0,
        last_sync_at: Some(200),
        last_error: None,
        needs_repair: false,
        unresolved_conflicts: 1,
        peers: vec![timetrack_proto::SyncPeerView {
            device_id: "fedcba9876543210fedcba9876543210".into(),
            last_published_at: 90,
            last_merged_through: 80,
            last_seen_at: 200,
            quarantined: false,
            stale: true,
            last_warning: None,
        }],
    };
    let lines = crate::format::format_sync_status(&status).join("\n");
    assert!(lines.contains("enabled:   yes"));
    assert!(lines.contains("fedcba98  published=90 merged=80 [stale]"));
}

#[test]
fn all_command_groups_parse() {
    // Entries
    assert!(matches!(
        Cli::try_parse_from(["timetrack", "add", "-S", "-60", "-E", "-30", "-d", "dev"])
            .unwrap()
            .command,
        Some(Command::Add { .. })
    ));
    assert!(matches!(
        Cli::try_parse_from(["timetrack", "duration", "-f", "30m"])
            .unwrap()
            .command,
        Some(Command::Duration { .. })
    ));
    assert!(matches!(
        Cli::try_parse_from(["timetrack", "past", "-f", "30m", "-E", "-60"])
            .unwrap()
            .command,
        Some(Command::Past { .. })
    ));
    assert!(matches!(
        Cli::try_parse_from(["timetrack", "quick", "-m", "15"])
            .unwrap()
            .command,
        Some(Command::Quick { minutes: 15, .. })
    ));
    assert!(matches!(
        Cli::try_parse_from(["timetrack", "shorten", "e1", "-E", "-10"])
            .unwrap()
            .command,
        Some(Command::Shorten { .. })
    ));
    assert!(matches!(
        Cli::try_parse_from(["timetrack", "undo", "e1"])
            .unwrap()
            .command,
        Some(Command::Undo { .. })
    ));
    assert!(matches!(
        Cli::try_parse_from(["timetrack", "delete", "e1"])
            .unwrap()
            .command,
        Some(Command::Delete { .. })
    ));
    assert!(matches!(
        Cli::try_parse_from(["timetrack", "set-text", "e1", "--", "-flag-like"])
            .unwrap()
            .command,
        Some(Command::SetText { .. })
    ));
    assert!(matches!(
        Cli::try_parse_from(["timetrack", "set-project", "e1", "Work"])
            .unwrap()
            .command,
        Some(Command::SetProject { .. })
    ));
    assert!(matches!(
        Cli::try_parse_from(["timetrack", "split", "e1", "-A", "-30"])
            .unwrap()
            .command,
        Some(Command::Split { .. })
    ));
    assert!(matches!(
        Cli::try_parse_from(["timetrack", "merge", "e1", "e2", "--yes"])
            .unwrap()
            .command,
        Some(Command::Merge { yes: true, .. })
    ));

    // Projects
    assert!(matches!(
        Cli::try_parse_from(["timetrack", "project", "Work"])
            .unwrap()
            .command,
        Some(Command::Project { .. })
    ));
    assert!(matches!(
        Cli::try_parse_from(["timetrack", "rename", "p1", "Office"])
            .unwrap()
            .command,
        Some(Command::Rename { .. })
    ));
    assert!(matches!(
        Cli::try_parse_from(["timetrack", "recolour", "p1", "2ea043"])
            .unwrap()
            .command,
        Some(Command::Recolour { .. })
    ));
    assert!(matches!(
        Cli::try_parse_from(["timetrack", "archive", "p1"])
            .unwrap()
            .command,
        Some(Command::Archive { .. })
    ));
    assert!(matches!(
        Cli::try_parse_from(["timetrack", "unarchive", "p1"])
            .unwrap()
            .command,
        Some(Command::Unarchive { .. })
    ));
    assert!(matches!(
        Cli::try_parse_from(["timetrack", "delete-project", "p1"])
            .unwrap()
            .command,
        Some(Command::DeleteProject { .. })
    ));

    // Export & read-only commands
    assert!(matches!(
        Cli::try_parse_from([
            "timetrack",
            "export",
            "--from",
            "2026-10-01",
            "--to",
            "2026-10-07"
        ])
        .unwrap()
        .command,
        Some(Command::Export { .. })
    ));
    assert!(matches!(
        Cli::try_parse_from(["timetrack", "snapshot"])
            .unwrap()
            .command,
        Some(Command::Snapshot)
    ));
    assert!(matches!(
        Cli::try_parse_from(["timetrack", "status"])
            .unwrap()
            .command,
        Some(Command::Status { json: false })
    ));
    assert!(matches!(
        Cli::try_parse_from(["timetrack", "list"]).unwrap().command,
        Some(Command::List { .. })
    ));
    assert!(matches!(
        Cli::try_parse_from(["timetrack", "import", "export.csv"])
            .unwrap()
            .command,
        Some(Command::Import { dry_run: false, .. })
    ));

    // Sources
    assert!(matches!(
        Cli::try_parse_from(["timetrack", "sources"])
            .unwrap()
            .command,
        Some(Command::Sources)
    ));
    assert!(matches!(
        Cli::try_parse_from(["timetrack", "refresh"])
            .unwrap()
            .command,
        Some(Command::Refresh { id: None })
    ));
    assert!(matches!(
        Cli::try_parse_from(["timetrack", "dismiss", "sg-1"])
            .unwrap()
            .command,
        Some(Command::Dismiss { .. })
    ));
}

#[test]
fn dispatch_covers_all_top_level_command_groups() {
    use std::sync::{Arc, Mutex};
    use timetrack_proto::socket::{Frame, Listener, Request, Response, read_frame, write_frame};

    let dir = std::env::temp_dir().join(format!("timetrack-cli-dispatch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sock = dir.join("tt.sock");
    let _ = std::fs::remove_file(&sock);

    // Single test mutating TIMETRACK_SOCKET so parallel unit tests never race.
    unsafe {
        std::env::set_var("TIMETRACK_SOCKET", &sock);
    }

    let now = now_ms();
    let e1 = EntryView {
        id: "e1".into(),
        project_id: "p1".into(),
        description: "coding".into(),
        started_at: now - 3_600_000,
        ended_at: now + 3_600_000,
        source: timetrack_proto::EntrySource::Manual,
        note: None,
    };
    let e2 = EntryView {
        id: "e2".into(),
        project_id: "p1".into(),
        description: "quick".into(),
        started_at: now - 7_200_000,
        ended_at: now - 3_600_000,
        source: timetrack_proto::EntrySource::QuickAdd,
        note: None,
    };
    let snap = Snapshot {
        tz: "UTC".into(),
        projects: vec![
            ProjectView {
                id: "p1".into(),
                name: "Work".into(),
                colour: None,
                archived: false,
            },
            ProjectView {
                id: "p2".into(),
                name: "Home".into(),
                colour: None,
                archived: false,
            },
        ],
        entries: vec![e1.clone(), e2.clone()],
        total_entries: 2,
        ..Default::default()
    };

    let seen: Arc<Mutex<Vec<Request>>> = Arc::default();
    let seen_srv = Arc::clone(&seen);
    let listener = Listener::bind(&sock).expect("fake socket must bind");

    let csv_sample = format!(
        "{}\ne9,NewProj,imported task,2026-10-06T12:00:00,2026-10-06T13:00:00,01:00:00,60,manual,\n",
        timetrack_core::CSV_HEADER
    );
    let csv_srv = csv_sample.clone();

    std::thread::spawn(move || {
        while let Ok(mut conn) = listener.accept() {
            let seen_srv = Arc::clone(&seen_srv);
            let snap = snap.clone();
            let e1 = e1.clone();
            let e2 = e2.clone();
            let csv_srv = csv_srv.clone();
            std::thread::spawn(move || {
                while let Ok(Some(Frame::Request(req))) = read_frame(&mut conn) {
                    seen_srv.lock().unwrap().push(req.clone());
                    let resp = match req {
                        Request::ApiVersion => {
                            Response::ApiVersion(timetrack_proto::socket::SOCKET_API_VERSION)
                        }
                        Request::Snapshot => Response::Snapshot(Box::new(snap.clone())),
                        Request::ListEntries { .. } => {
                            Response::EntriesPage(timetrack_proto::EntriesPage {
                                entries: vec![e1.clone()],
                                total: 1,
                            })
                        }
                        Request::Add { .. }
                        | Request::AddDuration { .. }
                        | Request::AddDurationEnding { .. }
                        | Request::QuickAdd { .. }
                        | Request::SetTimes { .. }
                        | Request::SetText { .. }
                        | Request::SetProject { .. }
                        | Request::Merge { .. }
                        | Request::ConfirmSuggestion { .. } => {
                            Response::Entry(Box::new(e1.clone()))
                        }
                        Request::Split { .. } => {
                            Response::EntryPair(Box::new(e1.clone()), Box::new(e2.clone()))
                        }
                        Request::UndoQuickAdd { .. }
                        | Request::DeleteEntry { .. }
                        | Request::DeleteProject { .. }
                        | Request::DismissSuggestion { .. }
                        | Request::RemoveSource { .. }
                        | Request::SyncUnpair { .. }
                        | Request::SyncRestoreConflict { .. } => Response::Unit,
                        Request::AddProject { name } => Response::Project(Box::new(ProjectView {
                            id: "p3".into(),
                            name,
                            colour: None,
                            archived: false,
                        })),
                        Request::UpdateProject { id, name, .. } => {
                            Response::Project(Box::new(ProjectView {
                                id,
                                name: if name.is_empty() { "Work".into() } else { name },
                                colour: None,
                                archived: false,
                            }))
                        }
                        Request::SetArchived { id, archived } => {
                            Response::Project(Box::new(ProjectView {
                                id,
                                name: "Work".into(),
                                colour: None,
                                archived,
                            }))
                        }
                        Request::ExportCsv { .. }
                        | Request::ExportCsvAt { .. }
                        | Request::ExportCsvRange { .. } => Response::Csv(csv_srv.clone()),
                        Request::AddSource {
                            kind,
                            locator,
                            project_id,
                            label,
                        } => Response::Source(Box::new(timetrack_proto::SourceView {
                            id: "src-1".into(),
                            kind,
                            locator,
                            project_id,
                            label,
                            has_credential: false,
                            username: None,
                        })),
                        Request::UpdateSource {
                            id,
                            kind,
                            locator,
                            project_id,
                            label,
                        } => Response::Source(Box::new(timetrack_proto::SourceView {
                            id,
                            kind,
                            locator,
                            project_id,
                            label,
                            has_credential: false,
                            username: None,
                        })),
                        Request::RemoveSourceCredential { id } => {
                            Response::Source(Box::new(timetrack_proto::SourceView {
                                id,
                                kind: "caldav".into(),
                                locator: "https://cal.test/u/".into(),
                                project_id: None,
                                label: "Cal".into(),
                                has_credential: false,
                                username: None,
                            }))
                        }
                        Request::ListSources => {
                            Response::Sources(vec![timetrack_proto::SourceView {
                                id: "src-1".into(),
                                kind: "caldav".into(),
                                locator: "https://cal.test/u/".into(),
                                project_id: None,
                                label: "Cal".into(),
                                has_credential: false,
                                username: None,
                            }])
                        }
                        Request::DiscoverCaldav { .. } => Response::CaldavCollections(vec![
                            timetrack_proto::CaldavCollectionView {
                                url: "https://cal.test/u/cal/".into(),
                                display_name: "Work".into(),
                                components: vec!["VEVENT".into()],
                            },
                        ]),
                        Request::RefreshSource { .. } => {
                            Response::Refresh(timetrack_proto::RefreshView {
                                fetched: 1,
                                inserted: 1,
                                updated: 0,
                                withdrawn: 0,
                                skipped: 0,
                                skip_reasons: Vec::new(),
                            })
                        }
                        Request::ListSuggestions => {
                            Response::Suggestions(vec![timetrack_proto::SuggestionView {
                                id: "sg-1".into(),
                                source_id: "src-1".into(),
                                external_uid: "uid-1".into(),
                                kind: "event".into(),
                                title: "Standup".into(),
                                started_at: now - 900_000,
                                ended_at: now,
                                status: "pending".into(),
                                entry_id: None,
                            }])
                        }
                        Request::SyncEnable { folder, .. } => {
                            Response::SyncEnable(Box::new(timetrack_proto::SyncEnableResult {
                                status: timetrack_proto::SyncStatusView {
                                    enabled: true,
                                    device_id: "dev1".into(),
                                    folder: Some(folder),
                                    has_key: true,
                                    merged_through: 0,
                                    compacted_through: 0,
                                    last_sync_at: None,
                                    last_error: None,
                                    needs_repair: false,
                                    unresolved_conflicts: 0,
                                    peers: vec![],
                                },
                                pairing_code: Some("CODE-1234".into()),
                                warnings: vec![],
                            }))
                        }
                        Request::SyncStatus => {
                            Response::SyncStatus(Box::new(timetrack_proto::SyncStatusView {
                                enabled: true,
                                device_id: "dev1".into(),
                                folder: Some("/tmp/sync".into()),
                                has_key: true,
                                merged_through: 1,
                                compacted_through: 0,
                                last_sync_at: None,
                                last_error: None,
                                needs_repair: false,
                                unresolved_conflicts: 0,
                                peers: vec![],
                            }))
                        }
                        Request::SyncNow | Request::SyncRepair => {
                            Response::SyncNow(Box::new(timetrack_proto::SyncNowView {
                                status: timetrack_proto::SyncStatusView {
                                    enabled: true,
                                    device_id: "dev1".into(),
                                    folder: Some("/tmp/sync".into()),
                                    has_key: true,
                                    merged_through: 1,
                                    compacted_through: 0,
                                    last_sync_at: None,
                                    last_error: None,
                                    needs_repair: false,
                                    unresolved_conflicts: 0,
                                    peers: vec![],
                                },
                                peers_read: 0,
                                applied_changes: 0,
                                new_conflicts: 0,
                                compacted_tombstones: 0,
                                warnings: vec![],
                            }))
                        }
                        Request::SyncShowCode | Request::SyncRotateKey => {
                            Response::SyncCode("CODE-5678".into())
                        }
                        Request::SyncConflicts { .. } => Response::SyncConflicts(vec![]),
                        _ => Response::Unit,
                    };
                    if write_frame(&mut conn, &Frame::Reply(Ok(resp))).is_err() {
                        break;
                    }
                }
            });
        }
    });

    let client = Client::connect().unwrap();
    let export_out = dir.join("out.csv");
    let import_in = dir.join("in.csv");
    std::fs::write(&import_in, &csv_sample).unwrap();

    let run_cmd = |args: &[&str]| {
        let cli = Cli::try_parse_from(args).unwrap();
        dispatch(client.clone(), cli.command_or_status()).unwrap();
    };

    // Entries group
    run_cmd(&["timetrack", "add", "-S", "-60", "-E", "-30", "-d", "dev"]);
    run_cmd(&["timetrack", "duration", "-f", "30m", "-d", "focus"]);
    run_cmd(&["timetrack", "past", "-f", "15m", "-E", "-30"]);
    run_cmd(&["timetrack", "quick", "-m", "15"]);
    run_cmd(&["timetrack", "shorten", "e1", "-E", "-10"]);
    run_cmd(&["timetrack", "undo", "e2"]);
    run_cmd(&["timetrack", "delete", "e1"]);
    run_cmd(&["timetrack", "set-text", "e1", "updated"]);
    run_cmd(&["timetrack", "set-project", "e1", "Home"]);
    run_cmd(&["timetrack", "split", "e1", "-A", "0"]);
    run_cmd(&["timetrack", "merge", "e1", "e2", "--yes"]);

    // Projects group
    run_cmd(&["timetrack", "project", "Alpha"]);
    run_cmd(&["timetrack", "rename", "p1", "Work2"]);
    run_cmd(&["timetrack", "recolour", "p1", "2ea043"]);
    run_cmd(&["timetrack", "archive", "p1"]);
    run_cmd(&["timetrack", "unarchive", "p1"]);
    run_cmd(&["timetrack", "delete-project", "p2"]);

    // Export & read group
    run_cmd(&[
        "timetrack",
        "export",
        "--scope",
        "week",
        "--at",
        "2026-10-12",
        "--out",
        export_out.to_str().unwrap(),
    ]);
    assert!(export_out.exists());
    run_cmd(&[
        "timetrack",
        "export",
        "--from",
        "2026-10-01",
        "--to",
        "2026-10-07",
    ]);
    run_cmd(&["timetrack", "snapshot"]);
    run_cmd(&["timetrack", "status"]);
    run_cmd(&["timetrack", "status", "--json"]);
    run_cmd(&["timetrack", "list", "--json", "-l", "5"]);
    run_cmd(&[
        "timetrack",
        "import",
        import_in.to_str().unwrap(),
        "--dry-run",
    ]);
    run_cmd(&["timetrack", "import", import_in.to_str().unwrap()]);

    // Sources group
    run_cmd(&["timetrack", "source-add", "cal.ics", "-p", "Work"]);
    run_cmd(&["timetrack", "source-update", "src-1", "--label", "Updated"]);
    run_cmd(&["timetrack", "sources"]);
    run_cmd(&[
        "timetrack",
        "source-discover",
        "https://cal.test/",
        "--json",
    ]);
    run_cmd(&["timetrack", "refresh"]);
    run_cmd(&["timetrack", "suggestions"]);
    run_cmd(&["timetrack", "confirm", "sg-1", "-p", "Work"]);
    run_cmd(&["timetrack", "dismiss", "sg-1"]);
    run_cmd(&["timetrack", "source-remove-credential", "src-1"]);
    run_cmd(&["timetrack", "source-remove", "src-1"]);

    // Missing username check before prompting on credential set
    let cred_cli = Cli::try_parse_from(["timetrack", "source-set-credential", "src-1"]).unwrap();
    let err = dispatch(client.clone(), cred_cli.command_or_status()).unwrap_err();
    assert!(err.to_string().contains("--username"));

    // Sync group
    run_cmd(&["timetrack", "sync", "enable", dir.to_str().unwrap()]);
    run_cmd(&["timetrack", "sync", "status"]);
    run_cmd(&["timetrack", "sync", "now", "--json"]);
    run_cmd(&["timetrack", "sync", "unpair", "--delete-file"]);
    run_cmd(&["timetrack", "sync", "show-code"]);
    run_cmd(&["timetrack", "sync", "rotate-key"]);
    run_cmd(&["timetrack", "sync", "conflicts"]);
    run_cmd(&["timetrack", "sync", "restore", "c1"]);
    run_cmd(&["timetrack", "sync", "repair"]);

    let reqs = seen.lock().unwrap();
    assert!(reqs.iter().any(|r| matches!(r, Request::Add { .. })));
    assert!(reqs.iter().any(|r| matches!(r, Request::AddProject { .. })));
    assert!(
        reqs.iter()
            .any(|r| matches!(r, Request::ExportCsvAt { .. }))
    );
    assert!(
        reqs.iter()
            .any(|r| matches!(r, Request::ExportCsvRange { .. }))
    );
    assert!(reqs.iter().any(|r| matches!(r, Request::ListSources)));
    assert!(reqs.iter().any(|r| matches!(r, Request::SyncEnable { .. })));
    assert!(reqs.iter().any(|r| matches!(r, Request::SyncRepair)));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn refresh_output_prints_sanitized_bounded_skip_reasons() {
    let plain = timetrack_proto::RefreshView {
        fetched: 3,
        inserted: 2,
        skipped: 0,
        updated: 0,
        withdrawn: 0,
        skip_reasons: Vec::new(),
    };
    assert_eq!(
        refresh_lines(&plain),
        vec!["fetched 3 item(s): 2 new suggestion(s), 0 skipped"]
    );

    let caldav_clean = timetrack_proto::RefreshView {
        updated: 2,
        withdrawn: 1,
        ..plain
    };
    assert_eq!(
        refresh_lines(&caldav_clean),
        vec!["fetched 3 item(s): 2 new suggestion(s), 0 skipped, 2 updated, 1 withdrawn"]
    );

    let with_skips = timetrack_proto::RefreshView {
        skipped: 3,
        skip_reasons: vec![
            "Yearly review: unsupported recurrence rule part BYWEEKNO".into(),
            "Evil\u{1b}[31m title\nnext\tline: missing UID".to_string(),
            "Holiday: all-day item is not suggested".into(),
        ],
        ..caldav_clean
    };
    let lines = refresh_lines(&with_skips);
    assert_eq!(
        lines,
        vec![
            "fetched 3 item(s): 2 new suggestion(s), 3 skipped, 2 updated, 1 withdrawn",
            "  skipped: Yearly review: unsupported recurrence rule part BYWEEKNO",
            "  skipped: Evil [31m title next line: missing UID",
            "  skipped: Holiday: all-day item is not suggested",
        ]
    );

    // Truncation: at most 10 reasons print, with the exact remainder counted.
    let many = timetrack_proto::RefreshView {
        fetched: 0,
        inserted: 0,
        skipped: 28,
        updated: 0,
        withdrawn: 0,
        skip_reasons: (0..20).map(|i| format!("Item {i}: missing UID")).collect(),
    };
    let many_lines = refresh_lines(&many);
    assert_eq!(
        many_lines.len(),
        12,
        "header + 10 reasons + remainder: {many_lines:?}"
    );
    assert_eq!(many_lines[1], "  skipped: Item 0: missing UID");
    assert_eq!(many_lines[10], "  skipped: Item 9: missing UID");
    assert_eq!(many_lines[11], "  and 18 more skipped");

    // Older service without skip_reasons: header only, no empty lines.
    let older = timetrack_proto::RefreshView {
        skip_reasons: Vec::new(),
        ..many
    };
    assert_eq!(
        refresh_lines(&older),
        vec!["fetched 0 item(s): 0 new suggestion(s), 28 skipped"]
    );
}

/// Render the complete CLI reference (root help plus every subcommand's long
/// help, recursively) from the clap definitions. Committed at docs/cli.md and
/// checked by `cli_reference_is_up_to_date`.
fn render_cli_reference() -> String {
    fn visit(cmd: &clap::Command, path: &str, depth: usize, out: &mut String) {
        let mut cmd = cmd.clone().term_width(100);
        let help = cmd.render_long_help().to_string();
        out.push_str(&format!(
            "{} `{}`\n\n```text\n{}\n```\n\n",
            "#".repeat(depth.min(6)),
            path,
            help.trim_end()
        ));
        for sub in cmd.get_subcommands().filter(|s| s.get_name() != "help") {
            let name = sub.get_name().to_string();
            visit(sub, &format!("{path} {name}"), depth + 1, out);
        }
    }
    let mut out = String::from(
        "# TimeTrack CLI reference\n\n\
         Generated from the clap definitions in `crates/timetrack-cli/src/main.rs`. Do not edit by hand; regenerate with:\n\n\
         ```sh\n\
         UPDATE_CLI_DOCS=1 cargo test -p timetrack-cli cli_reference_is_up_to_date\n\
         ```\n\n",
    );
    visit(&Cli::command(), "timetrack", 2, &mut out);
    out
}

#[test]
fn cli_reference_is_up_to_date() {
    let generated = render_cli_reference();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/cli.md");
    if std::env::var_os("UPDATE_CLI_DOCS").is_some() {
        std::fs::write(&path, generated).expect("write docs/cli.md");
        return;
    }
    // Git for Windows may check the file out with CRLF; the generator always
    // emits LF, so normalize before comparing.
    let committed = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .replace("\r\n", "\n");
    assert_eq!(
        committed, generated,
        "docs/cli.md is out of date; regenerate with `UPDATE_CLI_DOCS=1 cargo test -p timetrack-cli cli_reference_is_up_to_date`"
    );
}
