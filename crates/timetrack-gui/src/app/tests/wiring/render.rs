use super::{Rig, merge_snapshot, seeded_snapshot};
use crate::app::dialogs::ActiveModal;
use crate::app::dialogs::sync::{SyncDialog, SyncMode};
use crate::app::mouse::MouseField;
use crate::app::service::{Action, ExportCall, Msg};
use crate::app::tabs::Tab;
use crate::app::theme::{Palette, ResolvedTheme};
use gpui::{Background, Modifiers, TestAppContext, px, rgb, rgba, size};
use timetrack_core::{ExportScope, QUICK_ADD_MS};
use timetrack_proto::{
    Snapshot, SourceView, SuggestionView, SyncConflictView, SyncPeerView, SyncStatusView,
    TotalsView,
};

fn pal() -> Palette {
    Palette::for_theme(ResolvedTheme::Dark)
}

fn bg_action() -> Background {
    rgba(pal().action).into()
}

fn bg_neutral() -> Background {
    rgba(pal().neutral_button_bg).into()
}

fn tall_window(rig: &mut Rig) {
    rig.cx.simulate_resize(size(px(1400.), px(2200.)));
    rig.draw();
}

fn rich_snapshot() -> Snapshot {
    let mut snap = seeded_snapshot();
    let mut per = std::collections::BTreeMap::new();
    per.insert("p1".to_string(), 2 * 3_600_000);
    per.insert("p2".to_string(), 3_600_000);
    snap.week = TotalsView {
        total_ms: 3 * 3_600_000,
        per_project: per.clone(),
        entry_count: 3,
    };
    snap.all = TotalsView {
        total_ms: 9 * 3_600_000,
        per_project: per,
        entry_count: 9,
    };
    snap.over_24h_days = vec![super::anchor_day()];
    snap
}

fn rich_sources() -> Vec<SourceView> {
    vec![
        SourceView {
            id: "src-ics".into(),
            kind: "ics_file".into(),
            locator: "/home/u/cal.ics".into(),
            project_id: Some("p1".into()),
            label: "Personal".into(),
            has_credential: false,
            username: None,
        },
        SourceView {
            id: "src-caldav-ok".into(),
            kind: "caldav".into(),
            locator: "https://dav.example.org/cal".into(),
            project_id: Some("p2".into()),
            label: "Work CalDAV".into(),
            has_credential: true,
            username: Some("me@example.org".into()),
        },
        SourceView {
            id: "src-caldav-nocred".into(),
            kind: "caldav".into(),
            locator: "https://dav2.example.org/cal".into(),
            project_id: None, // unmapped branch
            label: "Unmapped CalDAV".into(),
            has_credential: false,
            username: None,
        },
    ]
}

fn enabled_sync_status() -> SyncStatusView {
    SyncStatusView {
        enabled: true,
        device_id: "0123456789abcdef".into(),
        folder: Some("/home/u/Sync/timetrack".into()),
        has_key: false, // missing key warning
        merged_through: 10,
        compacted_through: 5,
        last_sync_at: Some(1_760_000_000_000),
        last_error: Some("last round failed".into()),
        needs_repair: true,
        unresolved_conflicts: 1,
        peers: vec![
            SyncPeerView {
                device_id: "aaaaaaaaaaaaaaaa".into(),
                last_published_at: 1,
                last_merged_through: 1,
                last_seen_at: 1,
                quarantined: true,
                stale: false,
                last_warning: Some("quarantined snapshot".into()),
            },
            SyncPeerView {
                device_id: "bbbbbbbbbbbbbbbb".into(),
                last_published_at: 1,
                last_merged_through: 1,
                last_seen_at: 1,
                quarantined: false,
                stale: true,
                last_warning: None,
            },
            SyncPeerView {
                device_id: "cccccccccccccccc".into(),
                last_published_at: 1,
                last_merged_through: 1,
                last_seen_at: 1,
                quarantined: false,
                stale: false,
                last_warning: None,
            },
        ],
    }
}

fn conflict() -> SyncConflictView {
    SyncConflictView {
        id: "conflict-1".into(),
        kind: "entry".into(),
        record_id: "e1".into(),
        recorded_at: 1,
        loser_updated_at: 1,
        loser_device_id: "0123456789abcdef".into(),
        winner_updated_at: 2,
        winner_device_id: "aaaaaaaaaaaaaaaa".into(),
        summary: "losing edit".into(),
        restored_at: None,
    }
}

#[gpui::test]
fn connecting_placeholder_renders_on_every_tab_until_first_snapshot(cx: &mut TestAppContext) {
    let mut rig = Rig::open_connecting(cx);
    assert!(rig.read(|v| v.connecting()));

    for tab in [Tab::Home, Tab::Projects, Tab::Export] {
        rig.update(|v, cx| {
            v.tab = tab;
            cx.notify();
        });
        rig.draw();
        assert!(rig.read(|v| v.connecting()));
        assert!(rig.read(|v| !v.mouse.field_bounds.contains_key(&MouseField::Anchor)));
    }

    // First snapshot from service channel flips connecting off through render's drain.
    rig.push_snapshot(seeded_snapshot());
    rig.draw();
    assert!(!rig.read(|v| v.connecting()));
    assert_eq!(rig.read(|v| v.tab), Tab::Export);
    assert!(rig.read(|v| v.mouse.field_bounds.contains_key(&MouseField::Anchor)));
}

#[gpui::test]
fn tabs_settings_and_all_twelve_modals_render_with_state_transitions(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, rich_snapshot());
    rig.send_msg(Msg::Suggestions(vec![
        SuggestionView {
            id: "sug-1".into(),
            source_id: "src-ics".into(),
            external_uid: "u1".into(),
            kind: "event".into(),
            title: "Standup".into(),
            started_at: 0,
            ended_at: 1_800_000,
            status: "pending".into(),
            entry_id: None,
        },
        SuggestionView {
            id: "sug-2".into(),
            source_id: "src-ics".into(),
            external_uid: "u2".into(),
            kind: "task".into(),
            title: "Write notes".into(),
            started_at: 0,
            ended_at: 600_000,
            status: "pending".into(),
            entry_id: None,
        },
    ]));
    rig.send_msg(Msg::Sources(rich_sources()));
    rig.send_msg(Msg::SyncStatus(enabled_sync_status()));
    rig.send_msg(Msg::SyncConflicts(vec![conflict()]));

    // Home with alert pills, suggestions, breakdown, entries.
    rig.draw();
    assert_eq!(rig.read(|v| v.tab), Tab::Home);
    assert_eq!(rig.read(|v| v.cache.suggestions.len()), 2);

    // Projects with active and archived rows; also empty projects branch.
    rig.update(|v, cx| {
        v.tab = Tab::Projects;
        cx.notify();
    });
    rig.draw();
    let mut empty_proj_snap = seeded_snapshot();
    empty_proj_snap.projects.clear();
    rig.push_snapshot(empty_proj_snap);
    rig.draw();
    assert!(rig.read(|v| v.cache.snapshot.projects.is_empty()));
    rig.push_snapshot(rich_snapshot());
    rig.draw();

    // Export: Week anchor, Month scope, All scope (anchor inert), custom range with error + last_dest.
    rig.update(|v, cx| {
        v.tab = Tab::Export;
        cx.notify();
    });
    rig.draw();
    for scope in [ExportScope::Month, ExportScope::All, ExportScope::Week] {
        rig.update(|v, cx| {
            v.export.picker.set_scope(scope, &timetrack_core::Tz::utc());
            cx.notify();
        });
        rig.draw();
        assert_eq!(rig.read(|v| v.export.picker.scope), scope);
    }
    rig.update(|v, cx| {
        v.export.picker.select_range();
        v.export.picker.range.error = Some("range error text".into());
        v.export.last_dest = Some("/tmp/last.csv".into());
        cx.notify();
    });
    rig.draw();

    // Settings: Appearance, sources (mapped/unmapped/caldav credentials), sync enabled + warnings + conflicts.
    rig.update(|v, cx| {
        v.settings_open = true;
        cx.notify();
    });
    tall_window(&mut rig);
    assert!(rig.read(|v| v.settings_open));

    // Sync off branch in Settings.
    rig.update(|v, cx| {
        v.cache.sync_status = None;
        v.cache.sync_conflicts.clear();
        cx.notify();
    });
    rig.draw();

    // All twelve ActiveModal variants draw through render_prompts and update footer hints.
    rig.update(|v, _| {
        v.settings_open = false;
        v.cache.sources = rich_sources();
        v.cache.snapshot = rich_snapshot();
        v.tab = Tab::Home;
    });

    rig.update(|v, _| v.open_new_dialog());
    rig.draw();
    assert_eq!(rig.modal_kind(), Some("Entry"));

    rig.update(|v, _| v.open_project_prompt());
    rig.draw();
    assert_eq!(rig.modal_kind(), Some("Project"));

    rig.update(|v, _| {
        v.cache.snapshot = merge_snapshot();
        v.open_split_prompt();
    });
    rig.draw();
    assert_eq!(rig.modal_kind(), Some("Split"));

    rig.update(|v, _| v.open_merge_confirm());
    rig.draw();
    assert_eq!(rig.modal_kind(), Some("Merge"));

    rig.update(|v, _| v.open_delete_confirm());
    rig.draw();
    assert_eq!(rig.modal_kind(), Some("Delete"));

    rig.update(|v, _| {
        v.open_recolour_prompt_for_current();
        if let Some(ActiveModal::Recolour(p)) = v.modal.as_mut() {
            p.error = Some("bad hex".into());
        }
    });
    rig.draw();
    assert_eq!(rig.modal_kind(), Some("Recolour"));

    rig.update(|v, _| {
        v.cache
            .snapshot
            .projects
            .push(crate::app::testsupport::project("p_empty", "Empty"));
        v.open_delete_project_confirm("p_empty");
    });
    rig.draw();
    assert_eq!(rig.modal_kind(), Some("DeleteProject"));

    // Source create dialog (ics) and edit dialog (caldav with stored credential -> remove row).
    rig.update(|v, _| v.open_source_dialog());
    rig.draw();
    assert_eq!(rig.modal_kind(), Some("Source"));

    rig.update(|v, _| v.open_source_edit("src-caldav-ok"));
    rig.draw();
    assert_eq!(rig.modal_kind(), Some("Source"));
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Source(d)) if d.edit_id.as_deref() == Some("src-caldav-ok"))));

    rig.update(|v, _| v.open_source_remove_confirm("src-ics"));
    rig.draw();
    assert_eq!(rig.modal_kind(), Some("SourceRemove"));

    rig.update(|v, _| v.open_sync_dialog(SyncMode::Create));
    rig.draw();
    assert_eq!(rig.modal_kind(), Some("Sync"));

    rig.update(|v, _| v.open_sync_dialog(SyncMode::Join));
    rig.draw();
    assert_eq!(rig.modal_kind(), Some("Sync"));

    rig.update(|v, cx| {
        v.modal = Some(ActiveModal::SyncCode(
            crate::app::dialogs::sync::SyncCodeDialog {
                code: "PAIR-CODE-XYZ".into(),
                rotated: true,
                copied: true,
            },
        ));
        cx.notify();
    });
    rig.draw();
    assert_eq!(rig.modal_kind(), Some("SyncCode"));

    rig.update(|v, _| v.open_sync_unpair_confirm());
    rig.draw();
    assert_eq!(rig.modal_kind(), Some("SyncUnpair"));

    // Modal footer hints surface through `footer()` when there is no status notice.
    rig.update(|v, _| v.status = None);
    let footer_matches = rig.read(|v| {
        let hint = v.modal.as_ref().and_then(ActiveModal::footer_hint);
        hint.map(|h| v.footer() == h)
    });
    assert_eq!(footer_matches, Some(true));
}

#[gpui::test]
fn notify_wakes_observers_and_renders_updated_state(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    let count = std::rc::Rc::new(std::cell::Cell::new(0));
    let _sub = rig.cx.update(|_, app| {
        let c = count.clone();
        app.observe(&rig.view, move |_, _| c.set(c.get() + 1))
    });

    // Direct field mutation without cx.notify does not notify observers.
    rig.update(|v, _| {
        v.tab = Tab::Projects;
    });
    assert_eq!(count.get(), 0, "no notification without cx.notify()");

    // Mutation with cx.notify notifies and draws the new tab on next frame.
    rig.update(|v, cx| {
        v.tab = Tab::Export;
        cx.notify();
    });
    assert_eq!(count.get(), 1);
    rig.draw();
    assert_eq!(rig.read(|v| v.tab), Tab::Export);

    // Key-driven tab switch notifies via root on_key_down handler's cx.notify.
    rig.keys("tab");
    assert!(count.get() > 1, "key dispatch notified view observers");
    rig.draw();
    assert_eq!(rig.read(|v| v.tab), Tab::Home);
}

#[gpui::test]
fn home_quick_add_suggestion_and_recolour_buttons_click(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    tall_window(&mut rig);

    // Quick-add buttons are the row of action-coloured buttons on Home; click 2nd.
    let action_btns = rig.buttons_with_bg(bg_action());
    assert!(action_btns.len() >= 4, "four quick-add buttons painted");
    rig.cx
        .simulate_click(action_btns[1].center(), Modifiers::default());
    assert!(matches!(
        rig.take_action(),
        Some(Action::QuickAdd { project, ms }) if project == "p1" && ms == QUICK_ADD_MS[1]
    ));

    // Suggestion Confirm (`suggest-add`, compact action-coloured icon button below quick-add row).
    rig.send_msg(Msg::Suggestions(vec![SuggestionView {
        id: "sug-99".into(),
        source_id: "src-1".into(),
        external_uid: "uid".into(),
        kind: "event".into(),
        title: "Sync review".into(),
        started_at: 0,
        ended_at: 1_800_000,
        status: "pending".into(),
        entry_id: None,
    }]));
    rig.draw();
    let qa_y = action_btns[0].origin.y;
    let add_sug_btn: Vec<_> = rig
        .buttons_with_bg(bg_action())
        .into_iter()
        .filter(|b| b.origin.y > qa_y + px(20.) && b.size.width < px(45.))
        .collect();
    assert_eq!(
        add_sug_btn.len(),
        1,
        "one compact suggest-add button below quick-add row: {add_sug_btn:?}"
    );
    rig.cx
        .simulate_click(add_sug_btn[0].center(), Modifiers::default());
    assert!(matches!(
        rig.take_action(),
        Some(Action::ConfirmSuggestion(id)) if id == "sug-99"
    ));

    // Recolour prompt: swatch click selects preset, Save sends RecolourProject, Cancel closes.
    rig.keys("c");
    rig.draw();
    let green = rgb(0x2ea043);
    let swatch_bounds = rig.buttons_with_bg(green.into());
    let swatch = swatch_bounds
        .iter()
        .find(|b| b.size.width < px(30.) && b.size.height < px(30.))
        .copied()
        .expect("24x24 green preset swatch painted");
    rig.cx.simulate_click(swatch.center(), Modifiers::default());
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Recolour(p)) if p.text == "2ea043")
    ));

    // Save sits on the same row as Cancel (`recolour-cancel` is the only neutral button on Home).
    rig.draw();
    let cancel_btns = rig.buttons_with_bg(bg_neutral());
    assert_eq!(
        cancel_btns.len(),
        1,
        "only recolour Cancel neutral button visible: {cancel_btns:?}"
    );
    let save_y = cancel_btns[0].origin.y;
    let save_btns: Vec<_> = rig
        .buttons_with_bg(bg_action())
        .into_iter()
        .filter(|b| (b.origin.y - save_y).abs() < px(1.))
        .collect();
    assert_eq!(save_btns.len(), 1);
    rig.cx
        .simulate_click(save_btns[0].center(), Modifiers::default());
    assert_eq!(rig.modal_kind(), None);
    assert!(matches!(
        rig.take_action(),
        Some(Action::RecolourProject { id, colour }) if id == "p1" && colour == Some(0x2ea043)
    ));

    rig.keys("c");
    rig.draw();
    let cancel_btns = rig.buttons_with_bg(bg_neutral());
    rig.cx
        .simulate_click(cancel_btns[0].center(), Modifiers::default());
    assert_eq!(rig.modal_kind(), None);
    rig.assert_no_action();

    // Without any project, quick-add buttons paint inert (no click handler).
    let mut empty = Rig::open(
        cx,
        Snapshot {
            tz: "UTC".into(),
            ..Default::default()
        },
    );
    tall_window(&mut empty);
    let inert = empty.buttons_with_bg(bg_action());
    assert!(inert.len() >= 4);
    empty
        .cx
        .simulate_click(inert[0].center(), Modifiers::default());
    empty.assert_no_action();
}

#[gpui::test]
fn export_and_confirm_and_sync_buttons_click_end_to_end(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    rig.update(|v, cx| {
        v.tab = Tab::Export;
        cx.notify();
    });
    tall_window(&mut rig);

    // Stepper prev/next are the two neutral buttons on Export (anchor-prev then anchor-next).
    let step_btns = rig.buttons_with_bg(bg_neutral());
    assert_eq!(
        step_btns.len(),
        2,
        "two stepper buttons on Export: {step_btns:?}"
    );
    let a0 = rig.read(|v| v.export.picker.anchor_ms);
    rig.cx
        .simulate_click(step_btns[1].center(), Modifiers::default()); // next
    let a1 = rig.read(|v| v.export.picker.anchor_ms);
    assert!(a1 > a0);
    rig.draw();
    let step_btns = rig.buttons_with_bg(bg_neutral());
    rig.cx
        .simulate_click(step_btns[0].center(), Modifiers::default()); // prev
    assert_eq!(rig.read(|v| v.export.picker.anchor_ms), a0);
    // Stepping the anchor may queue background refresh actions (such as
    // preview fetches); drain them before asserting on Export save clicks.
    while rig.take_action().is_some() {}

    // Export buttons row: 4 action-coloured buttons (Week, Month, All, Range).
    let export_btns = rig.buttons_with_bg(bg_action());
    assert_eq!(
        export_btns.len(),
        4,
        "four export buttons painted: {export_btns:?}"
    );
    rig.cx
        .simulate_click(export_btns[0].center(), Modifiers::default()); // Week export
    match rig.take_action() {
        Some(Action::ExportCsv(ExportCall::Scoped(req))) => {
            assert_eq!(req.scope, ExportScope::Week);
            assert_eq!(req.period_id, "2026-W41");
        }
        other => panic!("expected scoped Week export, got {other:?}"),
    }
    rig.assert_no_action();
    rig.draw();
    let export_btns = rig.buttons_with_bg(bg_action());
    rig.cx
        .simulate_click(export_btns[3].center(), Modifiers::default()); // Range export
    assert!(matches!(
        rig.take_action(),
        Some(Action::ExportCsv(ExportCall::Range(_)))
    ));
    rig.assert_no_action();

    // Unordered range refuses locally with inline error on Range export click.
    rig.update(|v, _| {
        v.export.picker.range.from_ms = super::anchor_day() + 7 * 86_400_000;
        v.export.picker.range.to_ms = super::anchor_day();
    });
    rig.draw();
    let export_btns = rig.buttons_with_bg(bg_action());
    rig.cx
        .simulate_click(export_btns[3].center(), Modifiers::default());
    assert!(rig.read(|v| v.export.picker.range.error.is_some()));
    rig.assert_no_action();

    // Confirm banner Confirm and Cancel clicks (Merge on Home).
    rig.update(|v, cx| {
        v.tab = Tab::Home;
        v.cache.snapshot = merge_snapshot();
        v.selected = 0;
        cx.notify();
    });
    rig.draw();
    rig.update(|v, _| v.open_merge_confirm());
    rig.draw();
    let cancel_btns = rig.buttons_with_bg(bg_neutral());
    assert_eq!(
        cancel_btns.len(),
        1,
        "merge Cancel is the only neutral button on Home"
    );
    let cy = cancel_btns[0].origin.y;
    let confirm_btns: Vec<_> = rig
        .buttons_with_bg(bg_action())
        .into_iter()
        .filter(|b| (b.origin.y - cy).abs() < px(1.))
        .collect();
    assert_eq!(confirm_btns.len(), 1);
    rig.cx
        .simulate_click(confirm_btns[0].center(), Modifiers::default());
    assert_eq!(rig.modal_kind(), None);
    assert!(matches!(
        rig.take_action(),
        Some(Action::MergeEntries { .. })
    ));

    rig.update(|v, _| v.open_merge_confirm());
    rig.draw();
    let cancel_btns = rig.buttons_with_bg(bg_neutral());
    rig.cx
        .simulate_click(cancel_btns[0].center(), Modifiers::default());
    assert_eq!(rig.modal_kind(), None);
    rig.assert_no_action();

    // Settings sync off: Enable and Join buttons open Create / Join sync dialogs.
    rig.update(|v, cx| {
        v.settings_open = true;
        v.cache.sync_status = None;
        cx.notify();
    });
    tall_window(&mut rig);
    let sync_off_btns = rig.buttons_with_bg(bg_neutral());
    assert_eq!(
        sync_off_btns.len(),
        2,
        "Enable and Join buttons in sync-off card: {sync_off_btns:?}"
    );
    rig.cx
        .simulate_click(sync_off_btns[0].center(), Modifiers::default());
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Sync(d)) if d.mode == SyncMode::Create)
    ));
    rig.close_modal();

    rig.update(|v, cx| {
        v.settings_open = true;
        cx.notify();
    });
    tall_window(&mut rig);
    let sync_off_btns = rig.buttons_with_bg(bg_neutral());
    rig.cx
        .simulate_click(sync_off_btns[1].center(), Modifiers::default());
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Sync(d)) if d.mode == SyncMode::Join)
    ));
    rig.close_modal();

    // Settings sync enabled with conflict: bottom Restore button sends SyncRestoreConflict.
    rig.send_msg(Msg::SyncStatus(enabled_sync_status()));
    rig.send_msg(Msg::SyncConflicts(vec![conflict()]));
    rig.update(|v, cx| {
        v.settings_open = true;
        cx.notify();
    });
    tall_window(&mut rig);
    let neutral_btns = rig.buttons_with_bg(bg_neutral());
    assert!(
        neutral_btns.len() >= 3,
        "sync header action buttons + Restore buttons painted"
    );
    let last_y = neutral_btns.last().unwrap().origin.y;
    let restore_btns: Vec<_> = neutral_btns
        .into_iter()
        .filter(|b| (b.origin.y - last_y).abs() < px(1.))
        .collect();
    assert_eq!(
        restore_btns.len(),
        1,
        "one Restore button on bottom conflict row"
    );
    rig.cx
        .simulate_click(restore_btns[0].center(), Modifiers::default());
    assert!(matches!(
        rig.take_action(),
        Some(Action::SyncRestoreConflict(id)) if id == "conflict-1"
    ));

    // Sync dialog renders cleanly when opened directly via struct literal too.
    rig.update(|v, cx| {
        v.modal = Some(ActiveModal::Sync(SyncDialog::new(SyncMode::Create)));
        cx.notify();
    });
    rig.draw();
}
