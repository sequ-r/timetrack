use super::{Rig, merge_snapshot, seeded_snapshot};
use crate::app::dialogs::ActiveModal;
use crate::app::dialogs::entry::DialogField;
use crate::app::dialogs::source::{SourceField, SourceKind};
use crate::app::dialogs::sync::{SyncField, SyncMode};
use crate::app::service::{Action, now_ms};
use crate::app::textline::Caret;
use gpui::{Modifiers, TestAppContext};

fn shift_mods() -> Modifiers {
    Modifiers {
        shift: true,
        ..Modifiers::default()
    }
}

fn special(rig: &mut Rig, key: &str, shift: bool) {
    rig.key_event(
        key,
        None,
        Modifiers {
            shift,
            ..Modifiers::default()
        },
    );
}

fn type_chars(rig: &mut Rig, text: &str) {
    for ch in text.chars() {
        let s = ch.to_string();
        rig.press(&s, Some(&s), Modifiers::default());
    }
}

#[gpui::test]
fn entry_dialog_keys_tab_save_invalid_and_escape(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    rig.keys("a");
    assert_eq!(rig.modal_kind(), Some("Entry"));

    // Background shortcuts must not fire while the entry dialog owns keys:
    // Tab moves dialog fields, never the window tab; digits go into text, not quick-add.
    rig.draw();
    assert!(rig.read(|v| v.ime.live));
    special(&mut rig, "tab", false);
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if d.field == DialogField::Start)
    ));
    assert_eq!(rig.read(|v| v.tab), crate::app::tabs::Tab::Home);
    special(&mut rig, "tab", true);
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if d.field == DialogField::Description)));
    assert_eq!(rig.read(|v| v.tab), crate::app::tabs::Tab::Home);

    // Type via the live IME path; `1` is text here, never a background quick-add.
    rig.draw();
    rig.keys("1");
    assert!(
        rig.read(
            |v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if d.description == "1")
        )
    );
    rig.assert_no_action();
    type_chars(&mut rig, "n");
    assert_eq!(rig.modal_kind(), Some("Entry"));
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if d.description == "1n")
    ));

    // Save with valid default start=-60 end=now sends AddEntry and closes.
    special(&mut rig, "enter", false);
    match rig.take_action() {
        Some(Action::AddEntry {
            project,
            description,
            started_at,
            ended_at,
        }) => {
            assert_eq!(project, "p1");
            assert_eq!(description, "1n");
            assert!(ended_at >= started_at);
        }
        other => panic!("expected AddEntry, got {other:?}"),
    }
    assert_eq!(rig.modal_kind(), None);

    // Invalid input (start empty) keeps dialog open with error and sends nothing.
    rig.keys("a");
    rig.update(|v, _| {
        if let Some(ActiveModal::Entry(d)) = v.modal.as_mut() {
            d.start.clear();
        }
    });
    special(&mut rig, "enter", false);
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if d.error.as_deref() == Some("start cannot be empty"))));
    rig.assert_no_action();
    special(&mut rig, "escape", false);
    assert_eq!(rig.modal_kind(), None);
}

#[gpui::test]
fn edit_dialog_saves_text_times_and_project_actions(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    rig.keys("e");
    assert_eq!(rig.modal_kind(), Some("Entry"));
    rig.draw();

    // Tab to Project row: non-text row turns IME live flag off after paint.
    special(&mut rig, "tab", false);
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if d.field == DialogField::Project)));
    rig.draw();
    assert!(!rig.read(|v| v.ime.live));
    rig.keys("l");
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if d.project_choices[d.project_choice].0 == "p2")));
    rig.assert_no_action();

    // Back to Description, edit text via IME, set interior times, then save.
    special(&mut rig, "tab", true);
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if d.field == DialogField::Description)));
    rig.draw();
    rig.keys("ctrl-a");
    type_chars(&mut rig, "Revised");
    rig.update(|v, _| {
        if let Some(ActiveModal::Entry(d)) = v.modal.as_mut() {
            d.start = "-120".into();
            d.end = "-60".into();
            d.caret = Caret::at_end("-60");
        }
    });
    special(&mut rig, "enter", false);
    assert_eq!(rig.modal_kind(), None);

    let mut got = Vec::new();
    while let Some(a) = rig.take_action() {
        got.push(a);
    }
    assert_eq!(
        got.len(),
        3,
        "expected SetTimes, SetText, SetProject: {got:?}"
    );
    assert!(got.iter().any(|a| matches!(
        a,
        Action::SetText { id, description } if id == "e1" && description == "Revised"
    )));
    assert!(
        got.iter()
            .any(|a| matches!(a, Action::SetTimes { id, .. } if id == "e1"))
    );
    assert!(got.iter().any(|a| matches!(
        a,
        Action::SetProject { id, project } if id == "e1" && project == "p2"
    )));

    // Unchanged edit closes with NoChange and sends no actions.
    rig.keys("e");
    assert_eq!(rig.modal_kind(), Some("Entry"));
    special(&mut rig, "enter", false);
    assert_eq!(rig.modal_kind(), None);
    rig.assert_no_action();
}

#[gpui::test]
fn project_prompt_create_rename_and_blank_validation(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    rig.keys("n");
    assert_eq!(rig.modal_kind(), Some("Project"));
    special(&mut rig, "enter", false);
    assert!(
        rig.read(
            |v| matches!(v.modal.as_ref(), Some(ActiveModal::Project(p)) if p.error.is_some())
        )
    );
    rig.assert_no_action();

    rig.draw();
    assert!(rig.read(|v| v.ime.live));
    type_chars(&mut rig, "Deep Work");
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Project(p)) if p.name == "Deep Work" && p.error.is_none())));
    special(&mut rig, "enter", false);
    assert_eq!(rig.modal_kind(), None);
    assert!(matches!(
        rig.take_action(),
        Some(Action::AddProject(name)) if name == "Deep Work"
    ));

    // Rename current project via `r`, select-all and replace through IME.
    rig.keys("r");
    rig.draw();
    rig.keys("ctrl-a");
    type_chars(&mut rig, "Renamed");
    special(&mut rig, "enter", false);
    assert_eq!(rig.modal_kind(), None);
    assert!(matches!(
        rig.take_action(),
        Some(Action::UpdateProject { id, name }) if id == "p1" && name == "Renamed"
    ));
}

#[gpui::test]
fn split_prompt_validation_and_save(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, merge_snapshot());
    let now = now_ms();
    rig.keys("s");
    assert_eq!(rig.modal_kind(), Some("Split"));
    rig.update(|v, _| {
        if let Some(ActiveModal::Split(p)) = v.modal.as_mut() {
            p.started_at = now - 3_600_000;
            p.ended_at = now + 3_600_000;
        }
    });
    special(&mut rig, "enter", false);
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Split(p)) if p.error.as_deref() == Some("enter a split point, e.g. -30 or 09:30"))));
    rig.assert_no_action();

    rig.draw();
    assert!(rig.read(|v| v.ime.live));
    type_chars(&mut rig, "-30");
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Split(p)) if p.at == "-30")));
    special(&mut rig, "enter", false);
    assert_eq!(rig.modal_kind(), None);
    match rig.take_action() {
        Some(Action::SplitEntry { id, at_ms }) => {
            assert_eq!(id, "e1");
            assert!(at_ms > now - 3_600_000 && at_ms < now);
        }
        other => panic!("expected SplitEntry, got {other:?}"),
    }
}

#[gpui::test]
fn merge_delete_and_delete_project_confirm_routing(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, merge_snapshot());

    // Merge confirm: unrelated keys and Tab do not touch background or modal.
    rig.keys("m");
    assert_eq!(rig.modal_kind(), Some("Merge"));
    rig.draw();
    assert!(!rig.read(|v| v.ime.live));
    rig.keys("1 a");
    special(&mut rig, "tab", false);
    assert_eq!(rig.modal_kind(), Some("Merge"));
    assert_eq!(rig.read(|v| v.tab), crate::app::tabs::Tab::Home);
    rig.assert_no_action();
    rig.keys("m");
    assert_eq!(rig.modal_kind(), None);
    match rig.take_action() {
        Some(Action::MergeEntries { ids }) => {
            assert!(ids.contains(&"e1".to_string()) && ids.contains(&"e2".to_string()));
        }
        other => panic!("expected MergeEntries, got {other:?}"),
    }

    // Escape cancels merge without sending.
    rig.keys("m");
    special(&mut rig, "escape", false);
    assert_eq!(rig.modal_kind(), None);
    rig.assert_no_action();

    // Delete entry confirm via `d` key twice, and via Escape.
    rig.keys("d");
    assert_eq!(rig.modal_kind(), Some("Delete"));
    special(&mut rig, "escape", false);
    assert_eq!(rig.modal_kind(), None);
    rig.keys("d");
    rig.press("d", Some("d"), Modifiers::default());
    assert_eq!(rig.modal_kind(), None);
    assert!(matches!(rig.take_action(), Some(Action::DeleteEntry(id)) if id == "e1"));

    // Project with entries refuses deletion with a local status notice.
    rig.press("d", Some("D"), shift_mods());
    assert_eq!(rig.modal_kind(), None);
    assert!(rig.read(|v| v.status.is_some()));
    rig.assert_no_action();

    // Empty project: confirm via Shift+D twice or Escape once.
    rig.update(|v, _| {
        v.cache
            .snapshot
            .projects
            .push(crate::app::testsupport::project("p_empty", "Empty"));
        v.project_cursor = v
            .active_projects()
            .iter()
            .position(|p| p.id == "p_empty")
            .unwrap();
    });
    rig.draw();
    rig.press("d", Some("D"), shift_mods());
    assert_eq!(rig.modal_kind(), Some("DeleteProject"));
    rig.keys("1");
    assert_eq!(rig.modal_kind(), Some("DeleteProject"));
    rig.assert_no_action();
    special(&mut rig, "escape", false);
    assert_eq!(rig.modal_kind(), None);

    rig.press("d", Some("D"), shift_mods());
    rig.press("d", Some("D"), shift_mods());
    assert_eq!(rig.modal_kind(), None);
    assert!(matches!(rig.take_action(), Some(Action::DeleteProject(id)) if id == "p_empty"));
}

#[gpui::test]
fn recolour_prompt_key_typing_and_no_change(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    rig.keys("c");
    assert_eq!(rig.modal_kind(), Some("Recolour"));
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Recolour(p)) if p.text == "e05d65")
    ));

    // Prefilled unchanged hex is a NoChange save: closes without an action.
    special(&mut rig, "enter", false);
    assert_eq!(rig.modal_kind(), None);
    rig.assert_no_action();

    // Clear hex to empty then type a new colour through key-event typing (no IME).
    rig.keys("c");
    rig.draw();
    assert!(!rig.read(|v| v.ime.live));
    for _ in 0..6 {
        special(&mut rig, "backspace", false);
    }
    assert!(
        rig.read(
            |v| matches!(v.modal.as_ref(), Some(ActiveModal::Recolour(p)) if p.text.is_empty())
        )
    );
    type_chars(&mut rig, "3b9eff");
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Recolour(p)) if p.text == "3b9eff")
    ));
    special(&mut rig, "enter", false);
    assert_eq!(rig.modal_kind(), None);
    assert!(matches!(
        rig.take_action(),
        Some(Action::RecolourProject { id, colour }) if id == "p1" && colour == Some(0x3b9eff)
    ));

    // Empty hex clears an existing colour.
    rig.keys("c");
    for _ in 0..6 {
        special(&mut rig, "backspace", false);
    }
    special(&mut rig, "enter", false);
    assert_eq!(rig.modal_kind(), None);
    assert!(matches!(
        rig.take_action(),
        Some(Action::RecolourProject { id, colour }) if id == "p1" && colour.is_none()
    ));

    // Invalid hex stays open with error; Escape cancels.
    rig.keys("c");
    type_chars(&mut rig, "zz");
    special(&mut rig, "enter", false);
    assert!(
        rig.read(
            |v| matches!(v.modal.as_ref(), Some(ActiveModal::Recolour(p)) if p.error.is_some())
        )
    );
    rig.assert_no_action();
    special(&mut rig, "escape", false);
    assert_eq!(rig.modal_kind(), None);
}

#[gpui::test]
fn source_dialog_routing_secret_wipe_and_save(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    rig.keys("o");
    assert_eq!(rig.modal_kind(), Some("Source"));
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Source(d)) if d.field == SourceField::Locator)));

    // Empty locator refuses save with inline error.
    special(&mut rig, "enter", false);
    assert!(
        rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Source(d)) if d.error.is_some()))
    );
    rig.assert_no_action();

    // Type locator via IME, Tab to Label (skips nothing on ics), Tab to Project (skips username).
    rig.draw();
    assert!(rig.read(|v| v.ime.live));
    type_chars(&mut rig, "team.ics");
    special(&mut rig, "tab", false);
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Source(d)) if d.field == SourceField::Label)));
    rig.draw();
    type_chars(&mut rig, "Work Cal");
    special(&mut rig, "tab", false);
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Source(d)) if d.field == SourceField::Project)));
    rig.draw();
    assert!(!rig.read(|v| v.ime.live));

    // Save from Project row: sends AddSource and closes.
    special(&mut rig, "enter", false);
    assert_eq!(rig.modal_kind(), None);
    match rig.take_action() {
        Some(Action::AddSource {
            kind,
            locator,
            label,
            ..
        }) => {
            assert_eq!(kind, "ics_file");
            assert_eq!(locator, "team.ics");
            assert_eq!(label, "Work Cal");
        }
        other => panic!("expected AddSource, got {other:?}"),
    }

    // Switch to CalDAV: username and secret fields appear; secret never registers IME.
    rig.keys("o");
    rig.update(|v, _| {
        v.cycle_source_kind(1); // IcsFile -> IcsUrl
        v.cycle_source_kind(1); // IcsUrl -> Caldav
        v.focus_source_field(SourceField::Username);
    });
    rig.draw();
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Source(d)) if d.kind == SourceKind::Caldav && d.field == SourceField::Username)));
    assert!(rig.read(|v| v.ime.live));
    type_chars(&mut rig, "user@example.org");
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Source(d)) if d.username == "user@example.org")));

    rig.update(|v, _| v.focus_source_field(SourceField::Secret));
    rig.draw();
    assert!(
        !rig.read(|v| v.ime.live),
        "password field never registers IME handler"
    );
    type_chars(&mut rig, "s3cr3t");
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Source(d)) if d.secret == "s3cr3t" && d.focused_text().is_none())));
    rig.assert_no_action();
    special(&mut rig, "escape", false);
    assert_eq!(rig.modal_kind(), None);
    rig.assert_no_action();
}

#[gpui::test]
fn source_remove_confirm_key_and_button(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    rig.send_msg(crate::app::service::Msg::Sources(vec![
        crate::app::testsupport::source_view("src1", "Team Cal"),
    ]));
    rig.draw();

    rig.update(|v, _| v.open_source_remove_confirm("src1"));
    assert_eq!(rig.modal_kind(), Some("SourceRemove"));
    rig.keys("x");
    assert_eq!(rig.modal_kind(), Some("SourceRemove"));
    special(&mut rig, "escape", false);
    assert_eq!(rig.modal_kind(), None);
    rig.assert_no_action();

    // Confirm via the real painted button (danger background quad).
    rig.update(|v, _| v.open_source_remove_confirm("src1"));
    rig.draw();
    let pal = crate::app::theme::Palette::for_theme(crate::app::theme::ResolvedTheme::Dark);
    let danger_buttons = rig.buttons_with_bg(gpui::rgba(pal.danger).into());
    assert_eq!(
        danger_buttons.len(),
        1,
        "one danger button in the source-remove banner"
    );
    rig.cx
        .simulate_click(danger_buttons[0].center(), Modifiers::default());
    assert_eq!(rig.modal_kind(), None);
    assert!(matches!(rig.take_action(), Some(Action::RemoveSource(id)) if id == "src1"));
}

#[gpui::test]
fn sync_dialog_modes_validation_and_save(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    rig.update(|v, _| v.open_sync_dialog(SyncMode::Join));
    assert_eq!(rig.modal_kind(), Some("Sync"));
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Sync(d)) if d.field == SyncField::Folder)
    ));

    special(&mut rig, "enter", false);
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Sync(d)) if d.error.as_deref() == Some("folder path cannot be empty"))));
    rig.assert_no_action();

    rig.draw();
    type_chars(&mut rig, "/sync/shared");
    special(&mut rig, "enter", false); // folder set, pairing code still missing
    assert!(
        rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Sync(d)) if d.error.is_some()))
    );
    rig.assert_no_action();

    // Cycle mode on Mode row via `l` key (Join -> Create -> Join).
    rig.update(|v, _| v.focus_sync_field(SyncField::Mode));
    rig.draw();
    assert!(!rig.read(|v| v.ime.live));
    rig.keys("l");
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Sync(d)) if d.mode == SyncMode::Create)
    ));
    rig.keys("l");
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Sync(d)) if d.mode == SyncMode::Join)
    ));

    // Pairing code via IME then save.
    rig.update(|v, _| v.focus_sync_field(SyncField::PairingCode));
    rig.draw();
    assert!(rig.read(|v| v.ime.live));
    type_chars(&mut rig, "PAIR-CODE");
    special(&mut rig, "enter", false);
    assert_eq!(rig.modal_kind(), None);
    match rig.take_action() {
        Some(Action::SyncEnable {
            folder,
            pairing_code,
        }) => {
            assert_eq!(folder, "/sync/shared");
            assert_eq!(pairing_code.as_ref().map(|s| s.expose()), Some("PAIR-CODE"));
        }
        other => panic!("expected SyncEnable, got {other:?}"),
    }

    // Escape on a Create dialog cancels without sending.
    rig.update(|v, _| v.open_sync_dialog(SyncMode::Create));
    special(&mut rig, "escape", false);
    assert_eq!(rig.modal_kind(), None);
    rig.assert_no_action();
}

#[gpui::test]
fn sync_code_and_sync_unpair_handlers(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    rig.update(|v, cx| {
        v.modal = Some(ActiveModal::SyncCode(
            crate::app::dialogs::sync::SyncCodeDialog {
                code: "CODE-1234".into(),
                rotated: true,
                copied: false,
            },
        ));
        cx.notify();
    });
    rig.draw();
    // Pairing code modal has no textline: IME stays off.
    assert!(!rig.read(|v| v.ime.live));
    rig.update(|v, cx| v.copy_sync_code(cx));
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::SyncCode(d)) if d.copied)));
    assert_eq!(
        rig.cx
            .read_from_clipboard()
            .and_then(|i| i.text())
            .as_deref(),
        Some("CODE-1234")
    );
    special(&mut rig, "escape", false);
    assert_eq!(rig.modal_kind(), None);

    // Unpair confirm via key escape and via delete-file button click.
    rig.update(|v, _| v.open_sync_unpair_confirm());
    assert_eq!(rig.modal_kind(), Some("SyncUnpair"));
    special(&mut rig, "escape", false);
    assert_eq!(rig.modal_kind(), None);
    rig.assert_no_action();

    rig.update(|v, _| v.open_sync_unpair_confirm());
    rig.draw();
    let pal = crate::app::theme::Palette::for_theme(crate::app::theme::ResolvedTheme::Dark);
    let danger_buttons = rig.buttons_with_bg(gpui::rgba(pal.danger).into());
    assert_eq!(danger_buttons.len(), 1);
    rig.cx
        .simulate_click(danger_buttons[0].center(), Modifiers::default());
    assert_eq!(rig.modal_kind(), None);
    assert!(matches!(
        rig.take_action(),
        Some(Action::SyncUnpair { delete_file: true })
    ));
}
#[gpui::test]
fn source_edit_actions_and_missing_guards_and_cycle_helpers(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    rig.send_msg(crate::app::service::Msg::Sources(vec![
        crate::app::testsupport::source_view("src-ics", "Plain ICS"),
        crate::app::testsupport::source_view("src-bad", "Future Kind"),
        {
            let mut v = crate::app::testsupport::source_view("src-caldav", "CalDAV Src");
            v.kind = "caldav".into();
            v.has_credential = true;
            v.username = Some("saved@user".into());
            v
        },
        {
            let mut v = crate::app::testsupport::source_view("src-unknown", "Unknown Kind");
            v.kind = "unknown_kind".into();
            v
        },
    ]));
    rig.draw();

    // Missing source edit/remove set local status notices and open nothing.
    rig.update(|v, _| v.open_source_edit("nope"));
    assert_eq!(
        rig.read(|v| v.status.as_ref().map(|s| s.text.clone())),
        Some("that source is gone; refresh".to_string())
    );
    rig.update(|v, _| v.open_source_remove_confirm("nope"));
    assert_eq!(
        rig.read(|v| v.status.as_ref().map(|s| s.text.clone())),
        Some("that source is gone; refresh".to_string())
    );
    assert_eq!(rig.modal_kind(), None);

    // Unknown kind refuses edit with an explanatory note.
    rig.update(|v, _| v.open_source_edit("src-unknown"));
    assert_eq!(rig.modal_kind(), None);
    assert!(rig.read(|v| {
        v.status
            .as_ref()
            .is_some_and(|s| s.text.contains("newer than this GUI"))
    }));

    // Edit CalDAV source: secret removal toggle clears secret and sets flag, project cycle changes mapping.
    rig.update(|v, _| v.open_source_edit("src-caldav"));
    assert_eq!(rig.modal_kind(), Some("Source"));
    rig.update(|v, _| {
        v.focus_source_field(SourceField::Secret);
    });
    rig.draw();
    type_chars(&mut rig, "newsecret");
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Source(d)) if d.secret == "newsecret")
    ));
    rig.update(|v, _| {
        v.focus_source_field(SourceField::RemoveCredential);
        v.toggle_source_remove_credential();
    });
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Source(d)) if d.remove_credential && d.secret.is_empty())));
    // Toggle off again and change project mapping via cycle_source_project helper.
    rig.update(|v, _| v.toggle_source_remove_credential());
    let before_choice = rig.read(|v| match v.modal.as_ref() {
        Some(ActiveModal::Source(d)) => d.project_choice,
        _ => 0,
    });
    rig.update(|v, _| v.cycle_source_project(1));
    assert_ne!(
        rig.read(|v| match v.modal.as_ref() {
            Some(ActiveModal::Source(d)) => d.project_choice,
            _ => 0,
        }),
        before_choice
    );

    // Save edited CalDAV source -> UpdateSource action and dialog closed.
    special(&mut rig, "enter", false);
    assert_eq!(rig.modal_kind(), None);
    assert!(matches!(
        rig.take_action(),
        Some(Action::UpdateSource { ref id, .. }) if id == "src-caldav"
    ));

    // Other `source_sync` action senders reach the channel without touching a socket.
    rig.update(|v, _| {
        v.pick_sync_folder();
        v.sync_now();
        v.sync_repair();
        v.sync_show_code();
        v.cycle_source_kind(1); // no source modal open -> no-op
    });
    assert!(matches!(rig.take_action(), Some(Action::PickSyncFolder)));
    assert!(matches!(rig.take_action(), Some(Action::SyncNow)));
    assert!(matches!(rig.take_action(), Some(Action::SyncRepair)));
    assert!(matches!(rig.take_action(), Some(Action::SyncShowCode)));

    // `cycle_active_project` wraps over active projects.
    rig.update(|v, _| {
        assert_eq!(v.project_cursor, 0);
        v.cycle_active_project(1);
        assert_eq!(v.project_cursor, 1);
        v.cycle_active_project(-1);
        assert_eq!(v.project_cursor, 0);
        v.cycle_active_project(-1); // wraps backwards from 0 to last active (1)
        assert_eq!(v.project_cursor, 1);
    });
}
