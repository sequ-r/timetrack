use super::{Rig, seeded_snapshot};
use crate::app::dialogs::ActiveModal;
use crate::app::dialogs::entry::DialogField;
use crate::app::dialogs::source::SourceField;
use crate::app::dialogs::sync::{SyncField, SyncMode};
use crate::app::export::picker::RangeEnd;
use crate::app::mouse::MouseField;
use crate::app::tabs::Tab;
use crate::app::textline::Caret;
use gpui::{Bounds, Context, EntityInputHandler, Modifiers, TestAppContext, Window, point, px};
use std::ops::Range;

fn with_ime<R>(
    rig: &mut Rig,
    f: impl FnOnce(
        &mut crate::app::TimetrackView,
        &mut Window,
        &mut Context<crate::app::TimetrackView>,
    ) -> R,
) -> R {
    rig.view.update_in(&mut rig.cx, f)
}

fn text_at(rig: &mut Rig, range: Range<usize>) -> (Option<String>, Option<Range<usize>>) {
    with_ime(rig, |v, window, cx| {
        let mut adjusted = None;
        let s = v.text_for_range(range, &mut adjusted, window, cx);
        (s, adjusted)
    })
}

#[gpui::test]
fn ime_utf16_reads_selection_and_surrogate_boundaries(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    // No field focused: protocol reads return None.
    assert_eq!(text_at(&mut rig, 0..4), (None, None));
    assert!(with_ime(&mut rig, |v, w, cx| v.selected_text_range(false, w, cx)).is_none());

    rig.keys("n");
    rig.draw();
    let text = "caffè 🚀";
    rig.update(|v, _| {
        if let Some(ActiveModal::Project(p)) = v.modal.as_mut() {
            p.name = text.into();
            p.caret = Caret::at_end(text);
        }
    });
    rig.draw();

    // UTF-16 layout: c(0) a(1) f(2) f(3) è(4) space(5) 🚀(6..8).
    assert_eq!(text_at(&mut rig, 0..4).0.as_deref(), Some("caff"));
    assert_eq!(text_at(&mut rig, 4..5).0.as_deref(), Some("è"));
    assert_eq!(text_at(&mut rig, 6..8).0.as_deref(), Some("🚀"));

    // Out-of-range clamps and reports the adjusted UTF-16 range.
    assert_eq!(
        text_at(&mut rig, 0..999),
        (Some(text.to_string()), Some(0..8))
    );
    // Landing inside a surrogate pair floors to character start: 6..7 -> bytes 7..7 -> empty, adjusted 6..6.
    assert_eq!(text_at(&mut rig, 6..7), (Some(String::new()), Some(6..6)));

    // Collapsed selection reports caret offset in UTF-16 units (byte 7 = before 🚀 = utf16 6).
    rig.update(|v, _| {
        if let Some(ActiveModal::Project(p)) = v.modal.as_mut() {
            p.caret.pos = 7;
            p.caret.anchor = None;
        }
    });
    assert_eq!(
        with_ime(&mut rig, |v, w, cx| v.selected_text_range(false, w, cx))
            .map(|s| (s.range, s.reversed)),
        Some((6..6, false))
    );

    // Forward and reversed selections over "è 🚀" (bytes 4..11 = utf16 4..8).
    rig.update(|v, _| {
        if let Some(ActiveModal::Project(p)) = v.modal.as_mut() {
            p.caret.anchor = Some(4);
            p.caret.pos = 11;
        }
    });
    assert_eq!(
        with_ime(&mut rig, |v, w, cx| v.selected_text_range(false, w, cx))
            .map(|s| (s.range, s.reversed)),
        Some((4..8, false))
    );
    rig.update(|v, _| {
        if let Some(ActiveModal::Project(p)) = v.modal.as_mut() {
            p.caret.anchor = Some(11);
            p.caret.pos = 4;
        }
    });
    assert_eq!(
        with_ime(&mut rig, |v, w, cx| v.selected_text_range(true, w, cx))
            .map(|s| (s.range, s.reversed)),
        Some((4..8, true))
    );
    assert_eq!(
        with_ime(&mut rig, |v, w, cx| v.marked_text_range(w, cx)),
        None
    );
}

#[gpui::test]
fn ime_preedit_commit_and_unmark_flow_without_premature_save(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    rig.keys("a");
    rig.draw();
    assert!(rig.read(|v| v.ime.live));

    // Preedit starts: text appears bracketed as marked, not committed to service.
    with_ime(&mut rig, |v, w, cx| {
        v.replace_and_mark_text_in_range(None, "cafe", None, w, cx)
    });
    rig.draw();
    assert_eq!(
        with_ime(&mut rig, |v, w, cx| v.marked_text_range(w, cx)),
        Some(0..4)
    );
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if d.description == "cafe" && d.orig_description.is_empty())));
    rig.assert_no_action();

    // Preedit updates replace the marked range (never append), and honor relative UTF-16 cursor.
    with_ime(&mut rig, |v, w, cx| {
        v.replace_and_mark_text_in_range(None, "cafè", Some(3..3), w, cx)
    });
    assert_eq!(
        with_ime(&mut rig, |v, w, cx| v.marked_text_range(w, cx)),
        Some(0..4)
    );
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if d.description == "cafè" && d.caret.pos == 3 && d.caret.anchor.is_none())));
    rig.draw();
    // Candidate window bounds track the marked text while painted.
    let candidate = with_ime(&mut rig, |v, w, cx| {
        v.bounds_for_range(
            0..3,
            Bounds::new(point(px(1.), px(2.)), gpui::size(px(10.), px(10.))),
            w,
            cx,
        )
    })
    .unwrap();
    let field_bounds = rig.field_bounds(MouseField::Entry(DialogField::Description));
    assert!(
        candidate.origin.y >= field_bounds.origin.y - px(2.)
            && candidate.origin.y <= field_bounds.bottom() + px(2.)
    );

    // Unmark clears composing state but keeps the text.
    with_ime(&mut rig, |v, w, cx| v.unmark_text(w, cx));
    assert_eq!(
        with_ime(&mut rig, |v, w, cx| v.marked_text_range(w, cx)),
        None
    );
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if d.description == "cafè")
    ));

    // Mark again then commit with explicit UTF-16 range; commits exactly once, clears marked.
    with_ime(&mut rig, |v, w, cx| {
        v.replace_and_mark_text_in_range(Some(0..4), "caff", None, w, cx)
    });
    // Current text "caffè": range utf16 0..4 replaces "caffè" with "caff" -> text now "caff" marked 0..4.
    assert_eq!(
        with_ime(&mut rig, |v, w, cx| v.marked_text_range(w, cx)),
        Some(0..4)
    );
    with_ime(&mut rig, |v, w, cx| {
        v.replace_text_in_range(None, "caffè 🚀", w, cx)
    });
    assert_eq!(
        with_ime(&mut rig, |v, w, cx| v.marked_text_range(w, cx)),
        None
    );
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if d.description == "caffè 🚀")
    ));
    rig.assert_no_action();

    // Empty preedit replacement clears composing state.
    with_ime(&mut rig, |v, w, cx| {
        v.replace_and_mark_text_in_range(Some(0..6), "", None, w, cx)
    });
    assert_eq!(
        with_ime(&mut rig, |v, w, cx| v.marked_text_range(w, cx)),
        None
    );

    // A direct key-driven caret move abandons a composition while keeping its text.
    with_ime(&mut rig, |v, w, cx| {
        v.replace_and_mark_text_in_range(None, "deadline", None, w, cx)
    });
    assert!(with_ime(&mut rig, |v, w, cx| v.marked_text_range(w, cx)).is_some());
    rig.key_event("left", None, Modifiers::default());
    assert_eq!(
        with_ime(&mut rig, |v, w, cx| v.marked_text_range(w, cx)),
        None
    );
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if d.description.contains("deadline"))));
}

#[gpui::test]
fn ime_routes_to_source_sync_export_and_skips_secret_and_project(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());

    // Entry project row takes no text through IME.
    rig.keys("e");
    rig.update(|v, _| v.focus_dialog_field(DialogField::Project));
    rig.draw();
    assert_eq!(
        with_ime(&mut rig, |v, w, cx| v.marked_text_range(w, cx)),
        None
    );
    assert_eq!(text_at(&mut rig, 0..1), (None, None));
    with_ime(&mut rig, |v, w, cx| {
        v.replace_text_in_range(None, "x", w, cx)
    });
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if d.description == "Focus block")));
    // Export anchor typing when scope is inert is ignored too.
    rig.close_modal();

    // Entry Start field receives IME text instead of Description.
    rig.keys("e");
    rig.update(|v, _| v.focus_dialog_field(DialogField::Start));
    rig.draw();
    with_ime(&mut rig, |v, w, cx| {
        v.replace_text_in_range(None, "-45", w, cx)
    });
    assert!(
        rig.read(|v| matches!(v.modal.as_ref(), Some(ActiveModal::Entry(d)) if d.start == "-45"))
    );
    rig.close_modal();

    // Source username routes; secret is never exposed to IME protocol.
    rig.keys("o");
    rig.update(|v, _| {
        v.cycle_source_kind(1);
        v.cycle_source_kind(1); // Caldav
        v.focus_source_field(SourceField::Username);
    });
    rig.draw();
    with_ime(&mut rig, |v, w, cx| {
        v.replace_and_mark_text_in_range(None, "üml", Some(1..1), w, cx)
    });
    assert_eq!(
        with_ime(&mut rig, |v, w, cx| v.marked_text_range(w, cx)),
        Some(0..3)
    );
    with_ime(&mut rig, |v, w, cx| {
        v.replace_text_in_range(None, "umlaut", w, cx)
    });
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Source(d)) if d.username == "umlaut")
    ));
    rig.update(|v, _| v.focus_source_field(SourceField::Secret));
    with_ime(&mut rig, |v, w, cx| {
        v.replace_text_in_range(None, "nope", w, cx)
    });
    assert_eq!(text_at(&mut rig, 0..3), (None, None));
    assert!(
        rig.read(
            |v| matches!(v.modal.as_ref(), Some(ActiveModal::Source(d)) if d.secret.is_empty())
        )
    );
    rig.close_modal();

    // Sync pairing code field.
    rig.update(|v, _| v.open_sync_dialog(SyncMode::Join));
    rig.update(|v, _| v.focus_sync_field(SyncField::PairingCode));
    rig.draw();
    with_ime(&mut rig, |v, w, cx| {
        v.replace_text_in_range(None, "ABC123", w, cx)
    });
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Sync(d)) if d.pairing_code == "ABC123")
    ));
    rig.close_modal();

    // Export anchor (ImeTarget::Anchor).
    rig.update(|v, _| v.tab = Tab::Export);
    rig.update(|v, _| v.export.picker.start_editing());
    rig.draw();
    assert!(rig.read(|v| v.ime.live));
    with_ime(&mut rig, |v, w, cx| {
        v.replace_text_in_range(Some(0..10), "2026-11-20", w, cx)
    });
    assert_eq!(
        rig.read(|v| v.export.picker.anchor_text.clone()),
        "2026-11-20"
    );

    // Inert All scope: picker.ime_edit returns false, anchor text unchanged.
    rig.update(|v, _| {
        v.export
            .picker
            .set_scope(timetrack_core::ExportScope::All, &timetrack_core::Tz::utc())
    });
    // set_scope turns editing off; turn editing flag back on without is_active to hit ime_edit guard.
    rig.update(|v, _| v.export.picker.editing = true);
    let before = rig.read(|v| v.export.picker.anchor_text.clone());
    with_ime(&mut rig, |v, w, cx| {
        v.replace_text_in_range(None, "x", w, cx)
    });
    assert_eq!(rig.read(|v| v.export.picker.anchor_text.clone()), before);

    // Range From and To (ImeTarget::Range).
    rig.update(|v, _| {
        v.export.picker.select_range();
        v.export.picker.start_range_editing(RangeEnd::From);
        v.export.picker.range.from_text = "2026-10-01".into();
    });
    rig.draw();
    with_ime(&mut rig, |v, w, cx| {
        v.replace_text_in_range(Some(0..10), "2026-10-05", w, cx)
    });
    assert_eq!(
        rig.read(|v| v.export.picker.range.from_text.clone()),
        "2026-10-05"
    );

    rig.update(|v, _| v.export.picker.start_range_editing(RangeEnd::To));
    with_ime(&mut rig, |v, w, cx| {
        v.replace_text_in_range(Some(0..10), "2026-10-09", w, cx)
    });
    assert_eq!(
        rig.read(|v| v.export.picker.range.to_text.clone()),
        "2026-10-09"
    );

    rig.update(|v, _| v.export.picker.range.editing = None);
    rig.draw();
    assert!(!rig.read(|v| v.ime.live));
}

#[gpui::test]
fn ime_bounds_candidate_anchor_fallback_and_character_index(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    let fallback = Bounds::new(point(px(11.), px(22.)), gpui::size(px(30.), px(40.)));

    // No focused field: bounds_for_range falls back to element_bounds.
    let none_bounds = with_ime(&mut rig, |v, w, cx| {
        v.bounds_for_range(0..2, fallback, w, cx)
    });
    assert_eq!(none_bounds, Some(fallback));

    rig.keys("a");
    rig.update(|v, _| {
        if let Some(ActiveModal::Entry(d)) = v.modal.as_mut() {
            d.description = "caffè 🚀 plan".into();
            d.caret = Caret::at_end(&d.description);
        }
    });
    rig.draw();
    let field = MouseField::Entry(DialogField::Description);
    let fb = rig.field_bounds(field);

    // Caret-anchored candidate rect hugs the field row and widens with range length.
    let short = with_ime(&mut rig, |v, w, cx| {
        v.bounds_for_range(0..1, fallback, w, cx)
    })
    .unwrap();
    let long = with_ime(&mut rig, |v, w, cx| {
        v.bounds_for_range(0..6, fallback, w, cx)
    })
    .unwrap();
    assert_eq!(short.origin.y, fb.origin.y);
    assert_eq!(short.size.height, fb.size.height);
    assert!(long.size.width > short.size.width);
    assert!(long.size.width > px(0.));

    // Unknown paint bounds -> fallback to element_bounds even when field is focused.
    rig.update(|v, _| v.mouse.field_bounds.clear());
    let fallback_again = with_ime(&mut rig, |v, w, cx| {
        v.bounds_for_range(0..2, fallback, w, cx)
    });
    assert_eq!(fallback_again, Some(fallback));

    // Repaint restores bounds and character_index_for_point maps UTF-16 indices.
    rig.draw();
    let p0 = rig.point_at_text_byte(field, 4); // before è -> utf16 4
    let p1 = rig.point_at_text_byte(field, 7); // before 🚀 -> utf16 6
    let p2 = rig.point_at_text_byte(field, 11); // after 🚀 -> utf16 8
    let idx0 = with_ime(&mut rig, |v, w, cx| v.character_index_for_point(p0, w, cx));
    let idx1 = with_ime(&mut rig, |v, w, cx| v.character_index_for_point(p1, w, cx));
    let idx2 = with_ime(&mut rig, |v, w, cx| v.character_index_for_point(p2, w, cx));
    assert_eq!((idx0, idx1, idx2), (Some(4), Some(6), Some(8)));

    let off = with_ime(&mut rig, |v, w, cx| {
        v.character_index_for_point(point(px(0.), px(0.)), w, cx)
    });
    assert_eq!(off, None);

    // Plain typing when IME is not live uses the key handlers (filter & recolour); here
    // verify recolour prompt never sets ime_active.
    rig.close_modal();
    rig.update(|v, _| v.open_recolour_prompt_for_current());
    rig.draw();
    rig.draw();
    assert!(!rig.read(|v| v.ime.live));
    assert_eq!(
        with_ime(&mut rig, |v, w, cx| v.marked_text_range(w, cx)),
        None
    );
}
#[gpui::test]
fn ime_default_paste_delegates_to_replace_text_in_range(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    rig.keys("n");
    rig.draw();
    with_ime(&mut rig, |v, w, cx| {
        v.paste(gpui::ClipboardItem::new_string("pasted name".into()), w, cx)
    });
    assert!(rig.read(
        |v| matches!(v.modal.as_ref(), Some(ActiveModal::Project(p)) if p.name == "pasted name")
    ));
    // With no target focused, paste is a harmless no-op.
    rig.close_modal();
    with_ime(&mut rig, |v, w, cx| {
        v.paste(gpui::ClipboardItem::new_string("ignored".into()), w, cx)
    });
}

#[gpui::test]
fn export_caret_rect_aligns_with_painted_date_text(cx: &mut TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    rig.update(|v, _| v.tab = Tab::Export);
    rig.draw();
    let fallback = Bounds::new(point(px(1.), px(2.)), gpui::size(px(10.), px(10.)));

    for c in [0usize, 1, 4, 5, 8] {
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

        let fb = rig.field_bounds(MouseField::Anchor);
        // "2026-11-15" is ASCII, so UTF-16 range c..c+1 is byte range c..c+1.
        let rect = with_ime(&mut rig, |v, w, cx| {
            v.bounds_for_range(c..c + 1, fallback, w, cx)
        })
        .unwrap();
        let (expected_left, expected_right) = rig.cx.update(|window, _| {
            let x0 = crate::app::mouse::x_for_displayed_offset(window, "2026-11-15", c).unwrap();
            let x1 =
                crate::app::mouse::x_for_displayed_offset(window, "2026-11-15", c + 1).unwrap();
            (fb.left() + x0, fb.left() + x1)
        });
        assert!(
            (rect.origin.x - expected_left).abs() < px(0.5),
            "char {c}: rect left {} expected {}",
            rect.origin.x,
            expected_left
        );
        assert!(
            (rect.right() - expected_right).abs() < px(0.5),
            "char {c}: rect right {} expected {}",
            rect.right(),
            expected_right
        );
    }

    // Range From day field: also painted bare inside its own FieldHit.
    rig.update(|v, _| {
        v.export.picker.select_range();
        v.export.picker.start_range_editing(RangeEnd::From);
        v.export.picker.range.from_text = "2026-12-24".into();
        v.export.picker.range.from_caret = Caret::at_end(&v.export.picker.range.from_text);
    });
    rig.draw();
    let from_field = MouseField::Range(RangeEnd::From);
    assert_eq!(rig.read(|v| v.mouse_focused_field()), Some(from_field));
    let fb = rig.field_bounds(from_field);
    let rect = with_ime(&mut rig, |v, w, cx| {
        v.bounds_for_range(5..6, fallback, w, cx)
    })
    .unwrap();
    let (expected_left, expected_right) = rig.cx.update(|window, _| {
        let x0 = crate::app::mouse::x_for_displayed_offset(window, "2026-12-24", 5).unwrap();
        let x1 = crate::app::mouse::x_for_displayed_offset(window, "2026-12-24", 6).unwrap();
        (fb.left() + x0, fb.left() + x1)
    });
    assert!((rect.origin.x - expected_left).abs() < px(0.5));
    assert!((rect.right() - expected_right).abs() < px(0.5));
}
