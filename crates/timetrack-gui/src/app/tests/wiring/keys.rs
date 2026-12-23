use super::{Rig, seeded_snapshot};
use crate::app::dialogs::ActiveModal;
use crate::app::export::picker::RangeEnd;
use crate::app::tabs::Tab;
use crate::app::testsupport::day_anchor;
use crate::app::textline;
use gpui::{ClipboardItem, Modifiers};
use timetrack_core::QUICK_ADD_MS;
use timetrack_proto::Snapshot;

#[gpui::test]
fn tab_cycles_tabs_and_settings_via_real_key_dispatch(cx: &mut gpui::TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    assert_eq!(rig.read(|v| v.tab), Tab::Home);
    assert!(rig.read(|v| v.footer().contains("quick add")));

    rig.key_event("tab", None, Modifiers::default());
    assert_eq!(rig.read(|v| v.tab), Tab::Projects);
    rig.draw();
    rig.key_event("tab", None, Modifiers::default());
    assert_eq!(rig.read(|v| v.tab), Tab::Export);
    rig.draw();
    rig.key_event("tab", None, Modifiers::default());
    assert_eq!(rig.read(|v| v.tab), Tab::Home);
    rig.keys("shift-tab");
    assert_eq!(rig.read(|v| v.tab), Tab::Export);
    rig.keys("shift-tab");
    assert_eq!(rig.read(|v| v.tab), Tab::Projects);

    // Comma toggles Settings; Tab leaves Settings and advances the tab.
    rig.press(",", Some(","), Modifiers::default());
    assert!(rig.read(|v| v.settings_open));
    rig.draw();
    rig.key_event("tab", None, Modifiers::default());
    assert!(!rig.read(|v| v.settings_open));
    assert_eq!(rig.read(|v| v.tab), Tab::Export);

    // Comma then Escape closes Settings without changing the tab.
    rig.press(",", Some(","), Modifiers::default());
    assert!(rig.read(|v| v.settings_open));
    rig.key_event("escape", None, Modifiers::default());
    assert!(!rig.read(|v| v.settings_open));
    assert_eq!(rig.read(|v| v.tab), Tab::Export);
}

#[gpui::test]
fn project_and_entry_navigation_and_filter_keys(cx: &mut gpui::TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    // Two active projects (archived p3 is skipped).
    assert_eq!(rig.read(|v| v.project_cursor), 0);
    rig.keys("l");
    assert_eq!(rig.read(|v| v.project_cursor), 1);
    rig.keys("l");
    assert_eq!(
        rig.read(|v| v.project_cursor),
        1,
        "l stops at last active project"
    );
    rig.keys("h");
    assert_eq!(rig.read(|v| v.project_cursor), 0);
    rig.keys("h");
    assert_eq!(rig.read(|v| v.project_cursor), 0);

    // Three entries: j/k move selection within bounds.
    assert_eq!(rig.read(|v| v.selected), 0);
    rig.keys("j j j");
    assert_eq!(rig.read(|v| v.selected), 2);
    rig.keys("k k k");
    assert_eq!(rig.read(|v| v.selected), 0);

    // '/' opens the text filter; printable keys type, j/k stay bounded by matches.
    rig.keys("j");
    rig.keys("/");
    assert!(rig.read(|v| v.entry_filter.editing));
    rig.keys("focus");
    assert_eq!(rig.read(|v| v.entry_filter.query.clone()), "focus");
    assert_eq!(rig.read(|v| v.visible_entry_indices()), vec![0]);
    // Finish editing: j is movement now, bounded by the 1 filtered entry.
    rig.key_event("enter", None, Modifiers::default());
    assert!(!rig.read(|v| v.entry_filter.editing));
    rig.keys("j");
    assert_eq!(
        rig.read(|v| v.selected),
        0,
        "selection clamped to filtered list"
    );
    // Re-open filter editing on the query.
    rig.keys("/");
    assert!(rig.read(|v| v.entry_filter.editing));

    // Ctrl/Alt chords never leak into the filter query (printable_char gate).
    rig.keys("ctrl-a alt-a");
    assert_eq!(rig.read(|v| v.entry_filter.query.clone()), "focus");

    rig.keys("backspace");
    assert_eq!(rig.read(|v| v.entry_filter.query.clone()), "focu");
    rig.key_event("enter", None, Modifiers::default());
    assert!(!rig.read(|v| v.entry_filter.editing));
    assert_eq!(rig.read(|v| v.entry_filter.query.clone()), "focu");

    // Escape outside edit mode clears an active filter; inside edit mode also clears.
    rig.key_event("escape", None, Modifiers::default());
    assert!(!rig.read(|v| v.entry_filter.is_active()));
    assert_eq!(rig.read(|v| v.selected), 0);
    rig.keys("/ z escape");
    assert!(!rig.read(|v| v.entry_filter.is_active()));
    assert!(!rig.read(|v| v.entry_filter.editing));
}

#[gpui::test]
fn quick_add_and_undo_keys_send_actions_or_local_notices(cx: &mut gpui::TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    for (i, key) in ["1", "2", "3", "4"].iter().enumerate() {
        rig.keys(key);
        match rig.take_action() {
            Some(crate::app::service::Action::QuickAdd { project, ms }) => {
                assert_eq!(project, "p1");
                assert_eq!(ms, QUICK_ADD_MS[i]);
            }
            other => panic!("expected QuickAdd for {key}, got {other:?}"),
        }
    }
    assert_eq!(rig.read(|v| v.pending_outcomes.len()), 4);

    rig.keys("l 2");
    match rig.take_action() {
        Some(crate::app::service::Action::QuickAdd { project, ms }) => {
            assert_eq!(project, "p2");
            assert_eq!(ms, QUICK_ADD_MS[1]);
        }
        other => panic!("expected QuickAdd on p2, got {other:?}"),
    }

    // Undo targets the newest quick-add entry in the snapshot.
    rig.keys("u");
    assert!(matches!(
        rig.take_action(),
        Some(crate::app::service::Action::UndoQuickAdd(id)) if id == "e1"
    ));

    // No projects: quick-add and `a` explain locally without sending actions.
    let mut empty = Rig::open(
        cx,
        Snapshot {
            tz: "UTC".into(),
            ..Default::default()
        },
    );
    empty.keys("1 a");
    empty.assert_no_action();
    assert_eq!(
        empty.read(|v| v.footer()),
        "create a project on the Projects tab before adding time".to_string()
    );
    empty.keys("u");
    empty.assert_no_action();
    assert_eq!(empty.read(|v| v.footer()), "nothing to undo".to_string());
    empty.keys("e s d m c D r");
    assert_eq!(empty.modal_kind(), None);
    assert!(empty.read(|v| v.status.is_some()));
}

#[gpui::test]
fn home_shortcuts_open_expected_modals(cx: &mut gpui::TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    rig.keys("a");
    assert_eq!(rig.modal_kind(), Some("Entry"));
    rig.close_modal();

    rig.keys("e");
    match rig.read(|v| match v.modal.as_ref() {
        Some(ActiveModal::Entry(d)) => (d.edit_id.clone(), d.description.clone()),
        _ => (None, String::new()),
    }) {
        (Some(id), desc) => {
            assert_eq!(id, "e1");
            assert_eq!(desc, "Focus block");
        }
        (None, _) => panic!("expected edit dialog"),
    }
    rig.key_event("escape", None, Modifiers::default());
    assert_eq!(rig.modal_kind(), None);

    rig.keys("n");
    assert_eq!(rig.modal_kind(), Some("Project"));
    rig.key_event("escape", None, Modifiers::default());

    rig.keys("r");
    assert_eq!(rig.modal_kind(), Some("Project"));
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Project(p)) if p.edit_id.as_deref() == Some("p1") && p.name == "Work")));
    rig.key_event("escape", None, Modifiers::default());

    rig.keys("s");
    assert_eq!(rig.modal_kind(), Some("Split"));
    rig.key_event("escape", None, Modifiers::default());

    rig.keys("c");
    assert_eq!(rig.modal_kind(), Some("Recolour"));
    rig.draw();
    // Recolour hex has no caret: the input handler must NOT be registered.
    assert!(!rig.read(|v| v.ime.live));
    rig.key_event("escape", None, Modifiers::default());
    assert_eq!(rig.modal_kind(), None);

    rig.keys("o");
    assert_eq!(rig.modal_kind(), Some("Source"));
    rig.key_event("escape", None, Modifiers::default());
    assert_eq!(rig.modal_kind(), None);
}

#[gpui::test]
fn export_anchor_and_range_editing_via_keys(cx: &mut gpui::TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    rig.key_event("tab", None, Modifiers::default());
    rig.key_event("tab", None, Modifiers::default());
    assert_eq!(rig.read(|v| v.tab), Tab::Export);

    let a0 = rig.read(|v| v.export.picker.anchor_ms);
    rig.keys("]");
    let a1 = rig.read(|v| v.export.picker.anchor_ms);
    assert!(a1 > a0, "] steps export anchor forward");
    rig.draw();
    rig.keys("[");
    assert_eq!(rig.read(|v| v.export.picker.anchor_ms), a0);
    assert_eq!(
        rig.read(|v| v.export.picker.anchor_text.clone()),
        "2026-10-08"
    );

    // 't' starts editing; IME handler becomes live for the anchor day field.
    rig.keys("t");
    assert!(rig.read(|v| v.export.picker.editing));
    rig.draw();
    assert!(rig.read(|v| v.ime.live));
    rig.keys("backspace");
    assert_eq!(
        rig.read(|v| v.export.picker.anchor_text.clone()),
        "2026-10-0"
    );
    rig.key_event("escape", None, Modifiers::default());
    assert!(!rig.read(|v| v.export.picker.editing));
    assert_eq!(
        rig.read(|v| v.export.picker.anchor_text.clone()),
        "2026-10-08"
    );

    // Commit a typed day via ctrl-a + typed characters and enter.
    rig.keys("t");
    rig.draw();
    rig.keys("ctrl-a");
    for ch in "2026-11-15".chars() {
        let s = ch.to_string();
        rig.press(&s, Some(&s), Modifiers::default());
    }
    rig.key_event("enter", None, Modifiers::default());
    rig.draw();
    assert!(!rig.read(|v| v.export.picker.editing));
    assert_eq!(
        rig.read(|v| v.export.picker.anchor_text.clone()),
        "2026-11-15"
    );
    assert_eq!(
        rig.read(|v| v.export.picker.anchor_ms),
        day_anchor("2026-11-15")
    );

    // Bad day sets inline error and keeps editing open.
    rig.keys("t");
    rig.draw();
    rig.update(|v, _| v.export.picker.anchor_text = "not-a-day".into());
    rig.key_event("enter", None, Modifiers::default());
    assert!(rig.read(|v| v.export.picker.editing));
    assert!(rig.read(|v| v.export.picker.error.is_some()));
    rig.key_event("escape", None, Modifiers::default());

    // Range choice: 't' opens the From day, enter commits an ordered day, escape cancels To.
    rig.update(|v, _| v.export.picker.select_range());
    assert!(rig.read(|v| v.export.picker.is_range()));
    rig.keys("t");
    assert_eq!(
        rig.read(|v| v.export.picker.range.editing),
        Some(RangeEnd::From)
    );
    rig.draw();
    assert!(rig.read(|v| v.ime.live));
    rig.update(|v, _| {
        let r = &mut v.export.picker.range;
        r.from_text = "2026-10-01".into();
        r.from_caret = textline::Caret::at_end(&r.from_text);
    });
    rig.key_event("enter", None, Modifiers::default());
    assert_eq!(rig.read(|v| v.export.picker.range.editing), None);

    rig.update(|v, _| v.export.picker.start_range_editing(RangeEnd::To));
    rig.draw();
    rig.update(|v, _| {
        v.export.picker.range.to_text = "2026-09-01".into();
    });
    rig.key_event("escape", None, Modifiers::default());
    assert_eq!(rig.read(|v| v.export.picker.range.editing), None);
    assert_eq!(
        rig.read(|v| v.export.picker.range.to_text.clone()),
        timetrack_core::anchor_day_string(
            rig.read(|v| v.export.picker.range.to_ms),
            &timetrack_core::Tz::utc()
        )
    );

    // Non-Export tabs ignore '[' ']' and 't'.
    rig.keys("shift-tab");
    assert_eq!(rig.read(|v| v.tab), Tab::Projects);
    let before = rig.read(|v| v.export.picker.anchor_ms);
    rig.keys("] [ t");
    assert_eq!(rig.read(|v| v.export.picker.anchor_ms), before);
    assert!(!rig.read(|v| v.export.picker.editing));
}

#[gpui::test]
fn clipboard_chords_copy_cut_and_paste_through_view_handler(cx: &mut gpui::TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    rig.keys("a");
    rig.draw();
    assert!(rig.read(|v| v.ime.live));

    rig.update(|v, _| {
        if let Some(ActiveModal::Entry(d)) = v.modal.as_mut() {
            d.description = "caffè 🚀 plan".into();
            d.caret = textline::Caret::at_end(&d.description);
        }
    });
    rig.keys("ctrl-a ctrl-c");
    let clip = rig.cx.read_from_clipboard().and_then(|i| i.text());
    assert_eq!(clip.as_deref(), Some("caffè 🚀 plan"));
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if d.description == "caffè 🚀 plan")));

    // Cut removes the selection and keeps it on the clipboard.
    rig.keys("ctrl-x");
    assert_eq!(
        rig.cx
            .read_from_clipboard()
            .and_then(|i| i.text())
            .as_deref(),
        Some("caffè 🚀 plan")
    );
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if d.description.is_empty())
    ));

    // Paste inserts at the caret and strips control characters (single-line rule).
    rig.cx
        .write_to_clipboard(ClipboardItem::new_string("one\ntwo".into()));
    rig.keys("ctrl-v");
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if d.description == "onetwo")
    ));

    // Shift-left selects the previous character over multi-byte text.
    rig.keys("shift-left");
    let sel = rig.read(|v| match v.modal.as_ref() {
        Some(ActiveModal::Entry(d)) => {
            textline::selected_text(&d.description, &d.caret).map(str::to_string)
        }
        _ => None,
    });
    assert_eq!(sel.as_deref(), Some("o"));
}
