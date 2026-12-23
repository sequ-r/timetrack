use super::{Rig, merge_snapshot, seeded_snapshot};
use crate::app::dialogs::sync::SyncMode;
use crate::app::service::{Action, Msg};
use crate::app::status::StatusMsg;
use crate::app::theme::Palette;
use crate::app::theme::ResolvedTheme;
use gpui::Modifiers;
use timetrack_proto::{
    ClientError, SourceView, SuggestionView, SyncConflictView, SyncPeerView, SyncStatusView,
};

#[gpui::test]
fn drain_folds_service_messages_and_actions_reconcile_status(cx: &mut gpui::TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    assert!(!rig.read(|v| v.connecting()));

    // Missing service: footer offers Start the service; clicking it sends StartService.
    rig.send_msg(Msg::Error(StatusMsg::from(&ClientError::NoService)));
    rig.draw();
    assert!(rig.read(|v| v.service_missing()));
    assert!(!rig.read(|v| v.connecting()));
    let action_bg = palette_action();
    let buttons = rig.buttons_with_bg(action_bg);
    assert!(!buttons.is_empty());
    let start_btn = *buttons.last().unwrap();
    rig.cx
        .simulate_click(start_btn.center(), Modifiers::default());
    assert!(matches!(rig.take_action(), Some(Action::StartService)));

    // A fresh snapshot clears the connection notice via apply_snapshot in drain.
    rig.push_snapshot(seeded_snapshot());
    rig.draw();
    assert!(
        rig.read(|v| v.status.is_none()),
        "snapshot clears connection notice"
    );

    // ActionOk resolves a queued pending outcome sentence.
    rig.update(|v, _| v.pending_outcomes.clear());
    rig.keys("1");
    assert!(matches!(rig.take_action(), Some(Action::QuickAdd { .. })));
    assert_eq!(rig.read(|v| v.pending_outcomes.len()), 1);
    rig.send_msg(Msg::ActionOk);
    rig.draw();
    assert!(rig.read(|v| {
        v.status
            .as_ref()
            .is_some_and(|s| s.text.starts_with("added "))
    }));

    // Msg::Error pops the pending outcome and shows the refusal text.
    rig.keys("2");
    assert!(matches!(rig.take_action(), Some(Action::QuickAdd { .. })));
    rig.send_msg(Msg::Error(StatusMsg::local("refused by service")));
    rig.draw();
    assert_eq!(
        rig.read(|v| v.status.as_ref().map(|s| s.text.clone())),
        Some("refused by service".to_string())
    );
    assert_eq!(rig.read(|v| v.pending_outcomes.len()), 0);

    // ExportSaved records destination and portal flag.
    rig.send_msg(Msg::ExportSaved {
        status: "export written".into(),
        dest: "/home/u/week.csv".into(),
        via_portal: true,
    });
    rig.draw();
    assert_eq!(
        rig.read(|v| v.export.last_dest.clone()).as_deref(),
        Some("/home/u/week.csv")
    );
    assert!(rig.read(|v| v.export.last_via_portal));
    assert_eq!(rig.read(|v| v.footer()), "export written");

    // Auxiliary caches: suggestions, sources, sync status, sync conflicts.
    rig.send_msg(Msg::Suggestions(vec![SuggestionView {
        id: "sug1".into(),
        source_id: "src1".into(),
        external_uid: "uid1".into(),
        kind: "event".into(),
        title: "Standup".into(),
        started_at: 0,
        ended_at: 1_800_000,
        status: "pending".into(),
        entry_id: None,
    }]));
    rig.send_msg(Msg::Sources(vec![SourceView {
        id: "src1".into(),
        kind: "ics_file".into(),
        locator: "/tmp/cal.ics".into(),
        project_id: Some("p1".into()),
        label: "Team cal".into(),
        has_credential: false,
        username: None,
    }]));
    rig.send_msg(Msg::SyncStatus(sync_status(true)));
    rig.send_msg(Msg::SyncConflicts(vec![sync_conflict()]));
    rig.draw();
    assert_eq!(rig.read(|v| v.cache.suggestions.len()), 1);
    assert_eq!(rig.read(|v| v.cache.sources.len()), 1);
    assert!(rig.read(|v| v.cache.sync_status.as_ref().is_some_and(|s| s.enabled)));
    assert_eq!(rig.read(|v| v.cache.sync_conflicts.len()), 1);

    // SyncCode message opens the pairing-code modal; Escape/Enter closes it.
    rig.send_msg(Msg::SyncCode {
        code: "tt-sync-secret".into(),
        rotated: false,
    });
    rig.draw();
    assert_eq!(rig.modal_kind(), Some("SyncCode"));
    rig.keys("enter");
    assert_eq!(rig.modal_kind(), None);

    // SyncFolderPicked updates an open Sync dialog only.
    rig.update(|v, _| v.open_sync_dialog(SyncMode::Create));
    rig.draw();
    rig.send_msg(Msg::SyncFolderPicked("/picked/folder".into()));
    rig.draw();
    assert!(rig.read(|v| matches!(v.modal.as_ref(), Some(crate::app::dialogs::ActiveModal::Sync(d)) if d.folder == "/picked/folder")));
    rig.close_modal();
    rig.send_msg(Msg::SyncFolderPicked("/ignored".into()));
    rig.draw();
    assert_eq!(rig.modal_kind(), None);
}

#[gpui::test]
fn apply_snapshot_clamps_indices_and_preserves_inflight_anchor_edit(cx: &mut gpui::TestAppContext) {
    let mut snap = seeded_snapshot();
    snap.tz = "Europe/Rome".into();
    let mut rig = Rig::open(cx, merge_snapshot());
    rig.update(|v, _| {
        v.selected = 99;
        v.project_cursor = 99;
    });
    rig.push_snapshot(snap);
    rig.draw();
    assert_eq!(
        rig.read(|v| v.selected),
        2,
        "selected clamps to last visible entry"
    );
    assert_eq!(
        rig.read(|v| v.project_cursor),
        1,
        "project_cursor clamps to last active project"
    );
    assert_eq!(rig.read(|v| v.cache.snapshot.tz.clone()), "Europe/Rome");

    // While editing, snapshot arrival never clobbers the typed day text.
    rig.update(|v, _| {
        v.export.picker.start_editing();
        v.export.picker.anchor_text = "2026-01-01".into();
    });
    let mut newer = rig.read(|v| v.cache.snapshot.clone());
    newer.revision = 8;
    rig.push_snapshot(newer);
    rig.draw();
    assert_eq!(
        rig.read(|v| v.export.picker.anchor_text.clone()),
        "2026-01-01"
    );
}

#[gpui::test]
fn disconnected_message_channel_sets_footer_notice(cx: &mut gpui::TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    rig.msg_tx = None;
    rig.draw();
    assert_eq!(
        rig.read(|v| v.status.as_ref().map(|s| s.text.clone())),
        Some("the service thread stopped".to_string())
    );
}

#[gpui::test]
fn update_lifecycle_messages_and_u_key(cx: &mut gpui::TestAppContext) {
    let mut rig = Rig::open(cx, seeded_snapshot());
    rig.send_msg(Msg::UpdateAvailable {
        version: "9.9.9".into(),
        url: "https://example.invalid/timetrack.AppImage".into(),
    });
    rig.draw();
    assert!(rig.read(|v| v.update.available.is_some()));
    assert!(rig.read(|v| v.footer()).contains("U installs it"));

    // First U arms the download; second U sends InstallUpdate.
    rig.press(
        "u",
        Some("U"),
        gpui::Modifiers {
            shift: true,
            ..Modifiers::default()
        },
    );
    assert!(rig.read(|v| v.update.confirmed));
    assert!(rig.read(|v| {
        v.status
            .as_ref()
            .is_some_and(|s| s.text.contains("press U again"))
    }));
    rig.press(
        "u",
        Some("U"),
        gpui::Modifiers {
            shift: true,
            ..Modifiers::default()
        },
    );
    assert!(rig.read(|v| v.update.installing));
    assert!(matches!(
        rig.take_action(),
        Some(Action::InstallUpdate { ref version, .. }) if version == "9.9.9"
    ));

    rig.send_msg(Msg::UpdateInstalled {
        version: "9.9.9".into(),
    });
    rig.draw();
    assert_eq!(
        rig.read(|v| v.update.installed.clone()),
        Some("9.9.9".into())
    );
    assert!(!rig.read(|v| v.update.installing));
    assert!(rig.read(|v| v.footer()).contains("installed"));

    rig.send_msg(Msg::UpdateCurrent);
    rig.draw();
    assert!(rig.read(|v| v.update.checked));

    rig.send_msg(Msg::UpdateFailed {
        reason: "network down".into(),
    });
    rig.draw();
    assert_eq!(
        rig.read(|v| v.status.as_ref().map(|s| s.text.clone())),
        Some("update failed: network down".to_string())
    );

    // Without an available update, U on a host build produces a note and no action.
    let mut plain = Rig::open(cx, seeded_snapshot());
    plain.update(|v, _| v.update.channel = crate::app::update::UpdateChannel::HostBuild);
    plain.keys("shift-u");
    plain.assert_no_action();
    assert!(plain.read(|v| {
        v.status
            .as_ref()
            .is_some_and(|s| s.text.contains("host build"))
    }));
}

fn palette_action() -> gpui::Background {
    let pal = Palette::for_theme(ResolvedTheme::Dark);
    rgba_bg(pal.action)
}

fn rgba_bg(hex: u32) -> gpui::Background {
    gpui::rgba(hex).into()
}

fn sync_status(enabled: bool) -> SyncStatusView {
    SyncStatusView {
        enabled,
        device_id: "0123456789abcdef".into(),
        folder: enabled.then(|| "/sync".into()),
        has_key: true,
        merged_through: 1,
        compacted_through: 1,
        last_sync_at: None,
        last_error: None,
        needs_repair: false,
        unresolved_conflicts: 0,
        peers: vec![SyncPeerView {
            device_id: "fedcba9876543210".into(),
            last_published_at: 1,
            last_merged_through: 1,
            last_seen_at: 1,
            quarantined: false,
            stale: false,
            last_warning: None,
        }],
    }
}

fn sync_conflict() -> SyncConflictView {
    SyncConflictView {
        id: "c1".into(),
        kind: "entry".into(),
        record_id: "e1".into(),
        recorded_at: 1,
        loser_updated_at: 1,
        loser_device_id: "0123456789abcdef".into(),
        winner_updated_at: 2,
        winner_device_id: "fedcba9876543210".into(),
        summary: "conflicting edit".into(),
        restored_at: None,
    }
}
