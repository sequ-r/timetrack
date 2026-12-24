use super::{Rig, seeded_snapshot};
use crate::app::dialogs::ActiveModal;
use crate::app::dialogs::entry::DialogField;
use crate::app::dialogs::source::SourceField;
use crate::app::dialogs::sync::{SyncField, SyncMode};
use crate::app::export::picker::RangeEnd;
use crate::app::mouse::MouseField;
use crate::app::tabs::Tab;
use crate::app::textline::{self, Caret};
use gpui::{Bounds, EntityInputHandler, Modifiers, MouseButton, TestAppContext, point, px};

fn set_entry_text(rig: &mut Rig, field: DialogField, text: &str) {
    rig.update(|v, _| {
        if let Some(ActiveModal::Entry(d)) = v.modal.as_mut() {
            d.field = field;
            match field {
                DialogField::Description => d.description = text.to_string(),
                DialogField::Start => d.start = text.to_string(),
                DialogField::End => d.end = text.to_string(),
                DialogField::Project => {}
            }
            d.caret = Caret::at_end(text);
        }
    });
    rig.draw();
}

#[gpui::test]
fn click_places_caret_and_focuses_clicked_row(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    rig.keys("a");
    rig.draw();
    set_entry_text(&mut rig, DialogField::Description, "hello world");

    let desc = MouseField::Entry(DialogField::Description);
    let p = rig.point_at_text_byte(desc, 6);
    rig.cx.simulate_click(p, Modifiers::default());
    assert_eq!(rig.read(|v| v.mouse.drag), None, "click up releases drag");
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if d.field == DialogField::Description && d.caret.pos == 6 && d.caret.anchor.is_none())
    ));
    assert_eq!(rig.read(|v| v.mouse_focused_field()), Some(desc));
    assert!(rig.read(|v| v.mouse_field_focused(desc)));

    // Clicking an unfocused row focuses it and places the caret at the click.
    let start = MouseField::Entry(DialogField::Start);
    set_entry_text(&mut rig, DialogField::Description, "hello world");
    let ps = rig.point_at_text_byte(start, 1);
    rig.cx.simulate_click(ps, Modifiers::default());
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if d.field == DialogField::Start && d.caret.pos == 1)
    ));

    let end = MouseField::Entry(DialogField::End);
    let pe = rig.point_at_text_byte(end, 2);
    rig.cx.simulate_click(pe, Modifiers::default());
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if d.field == DialogField::End && d.caret.pos == 2)
    ));
}

#[gpui::test]
fn click_drag_selects_shift_extends_and_release_ends_drag(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    rig.keys("a");
    set_entry_text(&mut rig, DialogField::Description, "abcdefghij");
    let field = MouseField::Entry(DialogField::Description);

    let p2 = rig.point_at_text_byte(field, 2);
    rig.cx
        .simulate_mouse_down(p2, MouseButton::Left, Modifiers::default());
    assert_eq!(rig.read(|v| v.mouse.drag), Some(field));
    rig.draw();

    // Drag to byte 7 extends selection [2, 7) = "bcdefg" (re-measured after caret moved).
    let p7 = rig.point_at_text_byte(field, 7);
    rig.cx
        .simulate_mouse_move(p7, Some(MouseButton::Left), Modifiers::default());
    rig.draw();

    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if textline::selected_text(&d.description, &d.caret) == Some("cdefg"))
    ));

    // Drag straying over another row keeps selecting in the original field.
    let start_center = rig
        .field_bounds(MouseField::Entry(DialogField::Start))
        .center();
    rig.cx
        .simulate_mouse_move(start_center, Some(MouseButton::Left), Modifiers::default());
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if d.field == DialogField::Description && textline::selected_text(&d.description, &d.caret) == Some("cdefg"))
    ));

    // Release ends the drag; further motion does not extend.
    rig.cx
        .simulate_mouse_up(p7, MouseButton::Left, Modifiers::default());
    assert_eq!(rig.read(|v| v.mouse.drag), None);
    let p4 = rig.point_at_text_byte(field, 4);
    rig.cx.simulate_mouse_move(p4, None, Modifiers::default());
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if textline::selected_text(&d.description, &d.caret) == Some("cdefg"))
    ));

    // Shift-press in the already-focused field extends the held selection.
    let p5 = rig.point_at_text_byte(field, 5);
    let shift = Modifiers {
        shift: true,
        ..Modifiers::default()
    };
    rig.cx.simulate_click(p5, shift);
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if textline::selected_text(&d.description, &d.caret) == Some("cde"))
    ));

    // Plain press collapses the selection to a caret.
    rig.cx.simulate_click(p4, Modifiers::default());
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if d.caret.anchor.is_none() && d.caret.pos == 4)
    ));

    // Backward drag from 8 to 3 selects [3, 8) and Ctrl+C copies it.
    let p8 = rig.point_at_text_byte(field, 8);
    rig.cx
        .simulate_mouse_down(p8, MouseButton::Left, Modifiers::default());
    let p3 = rig.point_at_text_byte(field, 3);
    rig.cx
        .simulate_mouse_move(p3, Some(MouseButton::Left), Modifiers::default());
    rig.cx
        .simulate_mouse_up(p3, MouseButton::Left, Modifiers::default());
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if textline::selected_text(&d.description, &d.caret) == Some("defgh"))
    ));
    rig.keys("ctrl-c");
    assert_eq!(
        rig.cx
            .read_from_clipboard()
            .and_then(|i| i.text())
            .as_deref(),
        Some("defgh")
    );

    // Release outside the row also ends a held drag (on_mouse_up_out).
    rig.cx
        .simulate_mouse_down(p2, MouseButton::Left, Modifiers::default());
    assert_eq!(rig.read(|v| v.mouse.drag), Some(field));
    rig.cx.simulate_mouse_up(
        point(px(1.), px(1.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    assert_eq!(rig.read(|v| v.mouse.drag), None);
}

#[gpui::test]
fn multi_byte_caret_and_selection_over_utf8(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    rig.keys("a");
    let text = "caffè 🚀";
    set_entry_text(&mut rig, DialogField::Description, text);
    let field = MouseField::Entry(DialogField::Description);

    for byte in [0_usize, 4, 6, 7, text.len()] {
        let p = rig.point_at_text_byte(field, byte);
        rig.cx.simulate_click(p, Modifiers::default());
        let pos = rig.read(|v| match v.modal.as_ref() {
            Some(ActiveModal::Entry(d)) => d.caret.pos,
            _ => usize::MAX,
        });
        assert_eq!(pos, byte, "byte {byte} click placement in {text:?}");
    }

    // Drag selecting "è 🚀" (bytes 4..11).
    let p4 = rig.point_at_text_byte(field, 4);
    rig.cx
        .simulate_mouse_down(p4, MouseButton::Left, Modifiers::default());
    let pend = rig.point_at_text_byte(field, text.len());
    rig.cx
        .simulate_mouse_move(pend, Some(MouseButton::Left), Modifiers::default());
    rig.cx
        .simulate_mouse_up(pend, MouseButton::Left, Modifiers::default());
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if textline::selected_text(&d.description, &d.caret) == Some("è 🚀"))
    ));
}

#[gpui::test]
fn project_split_source_and_sync_fields_place_and_drag(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());

    // Project prompt (MouseField::Project).
    rig.keys("n");
    rig.draw();
    rig.update(|v, _| {
        if let Some(ActiveModal::Project(p)) = v.modal.as_mut() {
            p.name = "Caffè".into();
            p.caret = Caret::at_end(&p.name);
        }
    });
    rig.draw();
    let pfield = MouseField::Project;
    let p = rig.point_at_text_byte(pfield, 3);
    rig.cx.simulate_click(p, Modifiers::default());
    assert!(
        rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Project(d)) if d.caret.pos == 3))
    );
    let p_start = rig.point_at_text_byte(pfield, 1);
    rig.cx
        .simulate_mouse_down(p_start, MouseButton::Left, Modifiers::default());
    let p_end = rig.point_at_text_byte(pfield, 6);
    rig.cx
        .simulate_mouse_move(p_end, Some(MouseButton::Left), Modifiers::default());
    rig.cx
        .simulate_mouse_up(p_end, MouseButton::Left, Modifiers::default());
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Project(d)) if textline::selected_text(&d.name, &d.caret) == Some("affè"))
    ));
    rig.close_modal();

    // Split prompt (MouseField::Split) and in-flight composition abandoned by click.
    rig.keys("s");
    rig.draw();
    rig.update(|v, _| {
        if let Some(ActiveModal::Split(s)) = v.modal.as_mut() {
            s.at = "09:30".into();
            s.caret = Caret::at_end(&s.at);
            s.caret.marked = Some(0..2);
        }
    });
    rig.draw();
    let sfield = MouseField::Split;
    let sp = rig.point_at_text_byte(sfield, 2);
    rig.cx.simulate_click(sp, Modifiers::default());
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Split(d)) if d.caret.pos == 2 && d.caret.marked.is_none() && d.at == "09:30")
    ));
    rig.close_modal();

    // Source locator & label rows (MouseField::Source), plus drag branch for Source.
    rig.keys("o");
    rig.draw();
    let loc = MouseField::Source(SourceField::Locator);
    assert!(rig.read(|v| v.mouse_live_text(loc).is_some()));
    rig.update(|v, _| {
        if let Some(ActiveModal::Source(d)) = v.modal.as_mut() {
            d.locator = "https://cal.example".into();
            d.caret = Caret::at_end(&d.locator);
        }
    });
    rig.draw();
    let lp = rig.point_at_text_byte(loc, 5);
    rig.cx.simulate_click(lp, Modifiers::default());
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Source(d)) if d.field == SourceField::Locator && d.caret.pos == 5)
    ));
    rig.update(|v, _| {
        v.mouse_down(loc, 0, false);
        v.mouse_drag_to(loc, 5);
        assert!(v.mouse_up());
    });
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Source(d)) if textline::selected_text(&d.locator, &d.caret) == Some("https"))
    ));
    let label = MouseField::Source(SourceField::Label);
    let lbl_center = rig.field_bounds(label).center();
    rig.cx.simulate_click(lbl_center, Modifiers::default());
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Source(d)) if d.field == SourceField::Label)
    ));
    rig.close_modal();

    // Sync folder row (MouseField::Sync).
    rig.update(|v, _| v.open_sync_dialog(SyncMode::Join));
    rig.draw();
    let folder = MouseField::Sync(SyncField::Folder);
    rig.update(|v, _| {
        if let Some(ActiveModal::Sync(d)) = v.modal.as_mut() {
            d.folder = "/shared/folder".into();
            d.caret = Caret::at_end(&d.folder);
        }
    });
    rig.draw();
    let fp = rig.point_at_text_byte(folder, 7);
    rig.cx.simulate_click(fp, Modifiers::default());
    assert!(
        rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Sync(d)) if d.caret.pos == 7))
    );
    rig.close_modal();
}

#[gpui::test]
fn export_anchor_and_range_mouse_fields(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    rig.update(|v, _| v.tab = Tab::Export);
    rig.draw();

    // Anchor field is painted and mouse-live on Week scope.
    rig.update(|v, _| v.export.picker.start_editing());
    rig.draw();
    let anchor = MouseField::Anchor;
    assert!(rig.read(|v| v.mouse_live_text(anchor).is_some()));
    assert_eq!(rig.read(|v| v.mouse_focused_field()), Some(anchor));
    let original = rig.read(|v| v.export.picker.anchor_text.clone());
    let p = rig.point_at_text_byte(anchor, 3);
    rig.cx.simulate_click(p, Modifiers::default());
    assert_eq!(rig.read(|v| v.export.picker.caret.pos), 3);
    assert_eq!(rig.read(|v| v.export.picker.anchor_text.clone()), original);

    // Anchor drag through picker handlers.
    rig.update(|v, _| {
        v.mouse_down(anchor, 0, false);
        v.mouse_drag_to(anchor, 4);
        assert!(v.mouse_up());
    });
    let anchor_sel = rig.read(|v| {
        textline::selected_text(&v.export.picker.anchor_text, &v.export.picker.caret)
            .map(str::to_string)
    });
    assert_eq!(anchor_sel.as_deref(), Some("2026"));

    // Range fields painted and routed through mouse_down/mouse_drag_to.
    rig.update(|v, _| {
        v.export.picker.select_range();
        v.export.picker.start_range_editing(RangeEnd::From);
        v.export.picker.range.from_text = "2026-10-01".into();
        v.export.picker.range.from_caret = Caret::at_end(&v.export.picker.range.from_text);
    });
    rig.draw();
    let from = MouseField::Range(RangeEnd::From);
    let to = MouseField::Range(RangeEnd::To);
    assert!(rig.read(|v| v.mouse_live_text(from).is_some()));
    assert!(rig.read(|v| v.mouse_live_text(to).is_some()));
    assert_eq!(rig.read(|v| v.mouse_focused_field()), Some(from));

    rig.update(|v, _| {
        v.mouse_down(from, 2, false);
        v.mouse_drag_to(from, 6);
        assert!(v.mouse_up());
    });
    let from_sel = rig.read(|v| {
        textline::selected_text(
            &v.export.picker.range.from_text,
            &v.export.picker.range.from_caret,
        )
        .map(str::to_string)
    });
    assert_eq!(from_sel.as_deref(), Some("26-1"));

    // Switching back to a non-range scope makes range fields non-live and ignores press.
    rig.update(|v, _| {
        v.export.picker.set_scope(
            timetrack_core::ExportScope::Week,
            &timetrack_core::Tz::utc(),
        );
        v.mouse_down(from, 1, false);
        assert_eq!(v.mouse.drag, None);
    });
    assert!(rig.read(|v| v.mouse_live_text(to).is_none()));
}

#[gpui::test]
fn mouse_guards_stale_bounds_and_non_text_rows(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());

    // Press on non-open fields leaves no drag behind; stray release reports false.
    rig.update(|v, _| {
        v.mouse_down(MouseField::Project, 1, false);
        v.mouse_down(MouseField::Entry(DialogField::Description), 1, false);
        v.mouse_down(MouseField::Source(SourceField::Locator), 1, false);
        v.mouse_down(MouseField::Sync(SyncField::Folder), 1, false);
        v.mouse_down(MouseField::Range(RangeEnd::To), 1, false);
        v.mouse_drag_to(MouseField::Project, 3);
        assert!(!v.mouse_up());
        assert_eq!(v.mouse.drag, None);
    });

    // Anchor arm starts editing and a drag when picker is active (even on another tab).
    rig.update(|v, _| {
        v.mouse_down(MouseField::Anchor, 1, false);
        assert_eq!(v.mouse.drag, Some(MouseField::Anchor));
        assert!(v.export.picker.editing);
        assert!(v.mouse_up());
        assert!(v.mouse.drag.is_none());
        v.export.picker.editing = false;
    });

    // Off-field point is not a mouse field; bounds absent -> no mapping.
    assert_eq!(rig.read(|v| v.mouse_field_at(point(px(0.), px(0.)))), None);
    let desc = MouseField::Entry(DialogField::Description);
    assert!(rig.read(|v| v.mouse_hit_state(desc).is_none()));

    // Project row of edit dialog has no caret: live text and focused mouse field are None.
    rig.keys("e");
    rig.update(|v, _| v.focus_dialog_field(DialogField::Project));
    rig.draw();
    assert!(rig.read(|v| {
        v.mouse_live_text(MouseField::Entry(DialogField::Project))
            .is_none()
    }));
    assert_eq!(rig.read(|v| v.mouse_focused_field()), None);
    rig.close_modal();

    // Inapplicable Source and Sync fields stay None even with recorded bounds.
    rig.keys("o");
    rig.draw();
    let username = MouseField::Source(SourceField::Username);
    let fake_bounds = Bounds::new(point(px(0.), px(0.)), gpui::size(px(200.), px(30.)));
    rig.update(|v, _| v.record_field_bounds(username, fake_bounds));
    assert!(rig.read(|v| v.mouse_live_text(username).is_none()));
    assert!(rig.read(|v| v.mouse_hit_state(username).is_none()));
    let view = rig.view.clone();
    assert_eq!(
        rig.cx
            .update(|window, cx| view.read(cx).hit_text_offset(window, username, px(10.))),
        None
    );
    rig.close_modal();

    rig.update(|v, _| v.open_sync_dialog(SyncMode::Create));
    rig.draw();
    let code = MouseField::Sync(SyncField::PairingCode);
    rig.update(|v, _| v.record_field_bounds(code, fake_bounds));
    assert!(rig.read(|v| v.mouse_live_text(code).is_none()));
    rig.close_modal();

    // Anchor inert on All scope; missing painted bounds -> None for mouse_hit_state.
    rig.update(|v, _| {
        v.tab = Tab::Export;
        v.export
            .picker
            .set_scope(timetrack_core::ExportScope::All, &timetrack_core::Tz::utc());
    });
    rig.draw();
    assert!(rig.read(|v| v.mouse_live_text(MouseField::Anchor).is_none()));
    rig.update(|v, _| {
        v.export.picker.set_scope(
            timetrack_core::ExportScope::Week,
            &timetrack_core::Tz::utc(),
        );
        v.mouse.field_bounds.clear();
    });
    assert!(rig.read(|v| v.mouse_hit_state(MouseField::Anchor).is_none()));
}

/// A window point quarter of the way into painted character `k` of the
/// bare date text, measured from `bounds.left()` (FieldHit's left edge).
/// Sitting inside the character's left half makes nearest-boundary hit
/// testing land on offset `k` with no midpoint tie-breaking.
fn bare_date_char_point(
    rig: &mut Rig,
    bounds: Bounds<gpui::Pixels>,
    bare_text: &str,
    k: usize,
) -> gpui::Point<gpui::Pixels> {
    rig.cx.update(|window, _| {
        let x0 = crate::app::mouse::x_for_displayed_offset(window, bare_text, k).unwrap();
        let x1 = crate::app::mouse::x_for_displayed_offset(window, bare_text, k + 1).unwrap();
        point(bounds.left() + x0 + (x1 - x0) * 0.25, bounds.center().y)
    })
}

#[gpui::test]
fn export_date_clicks_hit_painted_characters_without_prefix_shift(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    rig.update(|v, _| v.tab = Tab::Export);
    rig.update(|v, _| {
        v.export.picker.set_scope(
            timetrack_core::ExportScope::Week,
            &timetrack_core::Tz::utc(),
        );
        v.export.picker.start_editing();
        v.export.picker.anchor_text = "2026-11-15".into();
        v.export.picker.caret = Caret::at_end(&v.export.picker.anchor_text);
    });
    rig.draw();

    // Anchor is active, focused and caret sits at the end (so painted text
    // starts with the bare date, with the caret bar drawn after it).
    let anchor = MouseField::Anchor;
    assert_eq!(rig.read(|v| v.mouse_focused_field()), Some(anchor));
    assert!(rig.read(|v| {
        v.mouse_live_text(anchor)
            .is_some_and(|(t, _)| t == "2026-11-15")
    }));
    let bounds = rig.field_bounds(anchor);
    for k in [0usize, 1, 2, 3, 4, 7, 9] {
        let p = bare_date_char_point(&mut rig, bounds, "2026-11-15", k);
        let got = rig
            .view
            .update_in(&mut rig.cx, |v, w, _| v.hit_text_offset(w, anchor, p.x));
        // Characters 1, 2, 3 previously all collapsed to offset 0, and
        // positions 4, 7, 9 landed four characters too far left.
        assert_eq!(got, Some(k), "anchor click inside character {k}");
    }

    // Custom range From/To fields also paint bare YYYY-MM-DD text.
    rig.update(|v, _| {
        v.export.picker.select_range();
        v.export.picker.start_range_editing(RangeEnd::From);
        v.export.picker.range.from_text = "2026-11-15".into();
        v.export.picker.range.from_caret = Caret::at_end(&v.export.picker.range.from_text);
        v.export.picker.range.to_text = "2026-12-24".into();
        v.export.picker.range.to_caret = Caret::at_end(&v.export.picker.range.to_text);
    });
    rig.draw();

    for (end, bare) in [(RangeEnd::From, "2026-11-15"), (RangeEnd::To, "2026-12-24")] {
        let field = MouseField::Range(end);
        assert!(rig.read(|v| v.mouse_live_text(field).is_some()));
        let fbounds = rig.field_bounds(field);
        for k in [0usize, 1, 2, 3, 4, 7, 9] {
            let p = bare_date_char_point(&mut rig, fbounds, bare, k);
            let got = rig
                .view
                .update_in(&mut rig.cx, |v, w, _| v.hit_text_offset(w, field, p.x));
            assert_eq!(got, Some(k), "range {end:?} click inside character {k}");
        }
    }
}

#[gpui::test]
fn export_date_click_then_type_inserts_at_clicked_character(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    rig.update(|v, _| v.tab = Tab::Export);
    rig.draw();

    for k in [2usize, 5] {
        rig.update(|v, _| {
            v.export.picker.set_scope(
                timetrack_core::ExportScope::Week,
                &timetrack_core::Tz::utc(),
            );
            v.export.picker.start_editing();
            v.export.picker.anchor_text = "2026-11-15".into();
            v.export.picker.caret = Caret::at_end(&v.export.picker.anchor_text);
        });
        rig.draw();
        assert!(rig.read(|v| v.ime.live), "anchor field registers IME input");

        let bounds = rig.field_bounds(MouseField::Anchor);
        let p = bare_date_char_point(&mut rig, bounds, "2026-11-15", k);
        rig.cx.simulate_click(p, Modifiers::default());
        assert_eq!(rig.read(|v| v.export.picker.caret.pos), k);
        assert_eq!(rig.read(|v| v.mouse.drag), None, "click release ends drag");
        rig.draw();

        rig.view.update_in(&mut rig.cx, |v, w, cx| {
            v.replace_text_in_range(None, "9", w, cx);
        });

        let mut expected = String::from("2026-11-15");
        expected.insert(k, '9');
        assert_eq!(
            rig.read(|v| v.export.picker.anchor_text.clone()),
            expected,
            "typing after clicking character {k}"
        );
        assert_eq!(rig.read(|v| v.export.picker.caret.pos), k + 1);
        assert_eq!(rig.read(|v| v.export.picker.caret.anchor), None);
    }
}
