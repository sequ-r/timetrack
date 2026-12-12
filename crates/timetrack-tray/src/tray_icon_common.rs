/* tray/tray_icon_common.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Shared `tray-icon` / `muda` presentation, menu-id wire format, and
//! menu-tree mapping used by both the Windows (#155) and macOS (#156)
//! backends.
//!
//! All pure mapping items compile on every target so headless unit tests
//! pin them without a desktop; the live `muda` menu construction and
//! event draining are gated behind `cfg(any(windows, target_os = "macos"))`
//! where the `tray-icon` crate is present in the manifest.

use crate::actions::{TrayAction, quick_add_label};
use crate::menu::{MenuModel, ProjectItem};
use crate::state::NeutralStatus;
use std::collections::HashMap;
use timetrack_core::QUICK_ADD_MS;

/// The fallback snapshot cadence, in seconds: the same 60 s tick as the
/// Linux poll loop. Freshness normally arrives as a `Changed` announcement
/// the moment a mutation persists; this only covers a missed signal and
/// noticing that the service has gone away.
pub const POLL_SECS: u64 = 60;

/// Maximum wait before the UI event loop re-checks sticky action errors
/// even when neither OS input nor a worker publish arrived, in
/// milliseconds.
pub const UI_TICK_MS: u32 = 500;

/// The tray icon's edge, in pixels. The bytes are generated (see
/// [`icon_rgba`]), not shipped as an asset.
pub const ICON_PX: u32 = 32;

/// The generated icon's RGBA bytes for one [`NeutralStatus`]: a filled
/// circle in the status colour with a darker ring on a transparent
/// background. Green sits idle-active, grey flat while the service is
/// down, red when something needs the user — the same three states the
/// Linux backend renders through `ksni::Status`.
pub fn icon_rgba(status: NeutralStatus) -> Vec<u8> {
    let (r, g, b) = status_color(status);
    let darken = |c: u8| (u16::from(c) * 3 / 5) as u8;
    let (dr, dg, db) = (darken(r), darken(g), darken(b));
    let px = ICON_PX as i32;
    let center = px as f32 / 2.0;
    let mut rgba = vec![0u8; (px * px * 4) as usize];
    for y in 0..px {
        for x in 0..px {
            let dx = x as f32 + 0.5 - center;
            let dy = y as f32 + 0.5 - center;
            let dist = dx.hypot(dy);
            let i = ((y * px + x) * 4) as usize;
            if dist <= center - 3.0 {
                rgba[i..i + 4].copy_from_slice(&[r, g, b, 0xFF]);
            } else if dist <= center - 1.0 {
                rgba[i..i + 4].copy_from_slice(&[dr, dg, db, 0xFF]);
            }
        }
    }
    rgba
}

/// The status colour [`icon_rgba`] fills with.
pub fn status_color(status: NeutralStatus) -> (u8, u8, u8) {
    match status {
        NeutralStatus::Active => (46, 204, 113),
        NeutralStatus::Passive => (128, 128, 128),
        NeutralStatus::NeedsAttention => (231, 76, 60),
    }
}

/// The menu-id separator: a control character the sanitizer turns into a
/// space, so no label text that survives [`build_native_menu`] can ever
/// contain it, while store ids (UUIDs) never do either.
const SEP: char = '\u{1f}';

/// Encode a [`TrayAction`] as a native menu id, so a row click round-trips
/// back through [`decode_action`] into the neutral [`dispatch`].
///
/// [`dispatch`]: crate::actions::dispatch
pub fn encode_action(action: &TrayAction) -> String {
    match action {
        TrayAction::QuickAdd {
            project_id,
            duration_ms,
        } => format!("qa{SEP}{project_id}{SEP}{duration_ms}"),
        TrayAction::Undo { project_id } => format!("undo{SEP}{project_id}"),
        TrayAction::DeleteEntry {
            entry_id,
            confirm_label,
        } => format!("del{SEP}{entry_id}{SEP}{confirm_label}"),
        TrayAction::OpenGui => "open".to_string(),
        TrayAction::Quit => "quit".to_string(),
    }
}

/// Decode a clicked menu id back into a [`TrayAction`]. `None` is an id
/// this backend never minted (a stale click, a foreign event): the runner
/// logs and ignores it. The quick-add bucket is validated, so a forged id
/// cannot quick-add an arbitrary duration.
pub fn decode_action(id: &str) -> Option<TrayAction> {
    let (tag, rest) = match id.split_once(SEP) {
        Some((tag, rest)) => (tag, Some(rest)),
        None => (id, None),
    };
    match (tag, rest) {
        ("open", None) => Some(TrayAction::OpenGui),
        ("quit", None) => Some(TrayAction::Quit),
        ("undo", Some(project_id)) if !project_id.contains(SEP) => Some(TrayAction::Undo {
            project_id: project_id.to_string(),
        }),
        ("qa", Some(rest)) => {
            let (project_id, ms) = rest.split_once(SEP)?;
            if project_id.contains(SEP) {
                return None;
            }
            let duration_ms: i64 = ms.parse().ok()?;
            if !QUICK_ADD_MS.contains(&duration_ms) {
                return None;
            }
            Some(TrayAction::QuickAdd {
                project_id: project_id.to_string(),
                duration_ms,
            })
        }
        ("del", Some(rest)) => {
            let (entry_id, confirm_label) = rest.split_once(SEP)?;
            if entry_id.contains(SEP) {
                return None;
            }
            Some(TrayAction::DeleteEntry {
                entry_id: entry_id.to_string(),
                confirm_label: confirm_label.to_string(),
            })
        }
        _ => None,
    }
}

/// The "Keep it" row's id: the cancel half of the delete confirm, which
/// is not a [`TrayAction`] (there is nothing to dispatch) but still needs
/// the entry id for its log line, like the Linux cancel closure.
pub fn keep_id(entry_id: &str) -> String {
    format!("keep{SEP}{entry_id}")
}

/// Parse a [`keep_id`]: the entry id whose deletion was cancelled, or
/// `None` for anything else (including every [`decode_action`] id).
pub fn parse_keep_id(id: &str) -> Option<&str> {
    let (tag, entry_id) = id.split_once(SEP)?;
    if tag == "keep" && !entry_id.contains(SEP) {
        Some(entry_id)
    } else {
        None
    }
}

/// One native menu row, backend-neutral like [`TrayAction`]: the runner
/// turns these into `muda` items, and the tests pin the structure without
/// a desktop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeMenuItem {
    /// A clickable (or disabled) row: `id` round-trips through
    /// [`decode_action`] (or [`parse_keep_id`]); disabled rows never fire.
    Action {
        id: String,
        label: String,
        enabled: bool,
    },
    Submenu {
        label: String,
        items: Vec<NativeMenuItem>,
    },
}

/// Build the native menu model from a snapshot's [`MenuModel`]: one
/// submenu per visible project, the overflow under "More projects", then
/// Open and Quit. Row labels mirror `backend_linux::project_submenu`
/// exactly — the disabled week-total row, the four quick-add buckets,
/// undo, and the delete-confirm pair — so the trays read as one app.
pub fn build_native_menu(model: &MenuModel, undo: &HashMap<String, String>) -> Vec<NativeMenuItem> {
    let mut items: Vec<NativeMenuItem> = model
        .visible
        .iter()
        .map(|p| project_submenu(p, undo.contains_key(&p.id)))
        .collect();
    if !model.overflow.is_empty() {
        items.push(NativeMenuItem::Submenu {
            label: "More projects".to_string(),
            items: model
                .overflow
                .iter()
                .map(|p| project_submenu(p, undo.contains_key(&p.id)))
                .collect(),
        });
    }
    items.push(NativeMenuItem::Action {
        id: encode_action(&TrayAction::OpenGui),
        label: "Open TimeTrack".to_string(),
        enabled: true,
    });
    items.push(NativeMenuItem::Action {
        id: encode_action(&TrayAction::Quit),
        label: "Quit".to_string(),
        enabled: true,
    });
    items
}

/// One project's submenu: the disabled week-total row, one row per
/// quick-add bucket (tray-5, #9), the undo row (tray-6, #10), and the
/// delete row with its confirm submenu (tray-7, #11).
fn project_submenu(project: &ProjectItem, can_undo: bool) -> NativeMenuItem {
    let mut submenu = vec![NativeMenuItem::Action {
        id: "noop".to_string(),
        label: format!(
            "This week: {}",
            timetrack_core::format_compact(project.week_ms)
        ),
        enabled: false,
    }];
    for ms in QUICK_ADD_MS {
        submenu.push(NativeMenuItem::Action {
            id: encode_action(&TrayAction::QuickAdd {
                project_id: project.id.clone(),
                duration_ms: ms,
            }),
            label: quick_add_label(ms),
            enabled: true,
        });
    }
    submenu.push(NativeMenuItem::Action {
        id: encode_action(&TrayAction::Undo {
            project_id: project.id.clone(),
        }),
        label: "Undo quick-add".to_string(),
        enabled: can_undo,
    });
    match &project.last_entry {
        Some(target) => {
            let when = timetrack_core::format_compact(target.duration_ms);
            let confirm_label = format!("Delete {when} from {}", project.name);
            submenu.push(NativeMenuItem::Submenu {
                label: format!("Delete last entry ({when})"),
                items: vec![
                    NativeMenuItem::Action {
                        id: encode_action(&TrayAction::DeleteEntry {
                            entry_id: target.id.clone(),
                            confirm_label: confirm_label.clone(),
                        }),
                        label: confirm_label,
                        enabled: true,
                    },
                    NativeMenuItem::Action {
                        id: keep_id(&target.id),
                        label: "Keep it".to_string(),
                        enabled: true,
                    },
                ],
            });
        }
        None => submenu.push(NativeMenuItem::Action {
            id: "noop".to_string(),
            label: "Nothing to delete".to_string(),
            enabled: false,
        }),
    }
    NativeMenuItem::Submenu {
        label: project.name.clone(),
        items: submenu,
    }
}

/// Drain every pending menu click produced by `muda` on the UI thread.
#[cfg(any(windows, target_os = "macos"))]
pub fn drain_menu_events(ctx: &crate::actions::DispatchContext) {
    use crate::actions::dispatch;
    use tray_icon::menu::MenuEvent;
    while let Ok(event) = MenuEvent::receiver().try_recv() {
        let id = event.id.as_ref();
        if let Some(action) = decode_action(id) {
            dispatch(action, ctx);
        } else if let Some(entry_id) = parse_keep_id(id) {
            println!("timetrack-tray: delete of {entry_id} cancelled");
        } else {
            eprintln!("timetrack-tray: ignoring unknown menu id");
        }
    }
}

/// Turn a [`build_native_menu`] model into a live `muda` menu. Every action
/// row carries its [`encode_action`] id; submenus only group.
#[cfg(any(windows, target_os = "macos"))]
pub fn build_muda_menu(items: &[NativeMenuItem]) -> anyhow::Result<tray_icon::menu::Menu> {
    use tray_icon::menu::{Menu, MenuItem, Submenu};
    let menu = Menu::new();
    append_items(&menu, items).map_err(|e| anyhow::anyhow!("could not build the menu: {e}"))?;
    return Ok(menu);

    fn append_items(parent: &Menu, items: &[NativeMenuItem]) -> Result<(), tray_icon::menu::Error> {
        for item in items {
            match item {
                NativeMenuItem::Action { id, label, enabled } => {
                    parent.append(&MenuItem::with_id(id.clone(), label, *enabled, None))?;
                }
                NativeMenuItem::Submenu { label, items } => {
                    let submenu = Submenu::new(label, true);
                    append_submenu(&submenu, items)?;
                    parent.append(&submenu)?;
                }
            }
        }
        return Ok(());

        fn append_submenu(
            parent: &Submenu,
            items: &[NativeMenuItem],
        ) -> Result<(), tray_icon::menu::Error> {
            for item in items {
                match item {
                    NativeMenuItem::Action { id, label, enabled } => {
                        parent.append(&MenuItem::with_id(id.clone(), label, *enabled, None))?;
                    }
                    NativeMenuItem::Submenu { label, items } => {
                        let submenu = Submenu::new(label, true);
                        append_submenu(&submenu, items)?;
                        parent.append(&submenu)?;
                    }
                }
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu::{LastEntry, MAX_PROJECTS, build_menu_model};
    use timetrack_proto::{EntryView, ProjectView, Snapshot};

    fn project(id: &str, name: &str, archived: bool) -> ProjectView {
        ProjectView {
            id: id.into(),
            name: name.into(),
            colour: None,
            archived,
        }
    }

    fn entry(id: &str, project_id: &str, duration_ms: i64) -> EntryView {
        EntryView {
            id: id.into(),
            project_id: project_id.into(),
            description: String::new(),
            started_at: 0,
            ended_at: duration_ms,
            source: timetrack_proto::EntrySource::QuickAdd,
            note: None,
        }
    }

    fn snapshot_with(projects: Vec<ProjectView>, week_ms: &[(&str, i64)]) -> Snapshot {
        let mut snapshot = Snapshot {
            projects,
            entries: Vec::new(),
            ..Default::default()
        };
        for (id, ms) in week_ms {
            snapshot.week.per_project.insert((*id).into(), *ms);
        }
        snapshot.week.total_ms = week_ms.iter().map(|(_, ms)| *ms).sum();
        snapshot
    }

    fn pixel(rgba: &[u8], x: u32, y: u32) -> [u8; 4] {
        let i = ((y * ICON_PX + x) * 4) as usize;
        [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
    }

    fn submenu_labels(items: &[NativeMenuItem]) -> Vec<String> {
        items
            .iter()
            .map(|item| match item {
                NativeMenuItem::Action { label, .. } => label.clone(),
                NativeMenuItem::Submenu { label, .. } => label.clone(),
            })
            .collect()
    }

    #[test]
    fn poll_cadence_matches_the_linux_loop() {
        // The worker is the Linux loop's twin: the same 60 s fallback.
        assert_eq!(POLL_SECS, 60);
        assert_eq!(
            std::time::Duration::from_secs(POLL_SECS).as_millis(),
            60_000
        );
    }

    #[test]
    fn icon_bytes_cover_the_full_square() {
        for status in [
            NeutralStatus::Active,
            NeutralStatus::Passive,
            NeutralStatus::NeedsAttention,
        ] {
            let rgba = icon_rgba(status);
            assert_eq!(rgba.len(), (ICON_PX * ICON_PX * 4) as usize);
        }
    }

    #[test]
    fn icon_states_are_distinct_circles_on_transparent_ground() {
        let active = icon_rgba(NeutralStatus::Active);
        let passive = icon_rgba(NeutralStatus::Passive);
        let attention = icon_rgba(NeutralStatus::NeedsAttention);
        assert_ne!(active, passive);
        assert_ne!(active, attention);
        assert_ne!(passive, attention);
        // The disc centre carries the status colour, opaque.
        assert_eq!(pixel(&active, 16, 16), [46, 204, 113, 0xFF]);
        assert_eq!(pixel(&passive, 16, 16), [128, 128, 128, 0xFF]);
        assert_eq!(pixel(&attention, 16, 16), [231, 76, 60, 0xFF]);
        // The corners stay transparent: a circle, not a square.
        for rgba in [&active, &passive, &attention] {
            assert_eq!(pixel(rgba, 0, 0)[3], 0);
            assert_eq!(pixel(rgba, ICON_PX - 1, ICON_PX - 1)[3], 0);
        }
        // The ring is the fill darkened, so the disc reads against light
        // and dark trays alike.
        let [r, g, b, a] = pixel(&active, 16, 1);
        assert_eq!(a, 0xFF);
        assert!(r < 46 && g < 204 && b < 113, "ring: {r} {g} {b}");
    }

    #[test]
    fn every_action_round_trips_through_its_menu_id() {
        let actions = vec![
            TrayAction::QuickAdd {
                project_id: "p1".into(),
                duration_ms: QUICK_ADD_MS[0],
            },
            TrayAction::QuickAdd {
                project_id: "p1".into(),
                duration_ms: QUICK_ADD_MS[1],
            },
            TrayAction::QuickAdd {
                project_id: "p1".into(),
                duration_ms: QUICK_ADD_MS[2],
            },
            TrayAction::QuickAdd {
                project_id: "p1".into(),
                duration_ms: QUICK_ADD_MS[3],
            },
            TrayAction::Undo {
                project_id: "p1".into(),
            },
            TrayAction::DeleteEntry {
                entry_id: "e9".into(),
                confirm_label: "Delete 15m from Work".into(),
            },
            TrayAction::OpenGui,
            TrayAction::Quit,
        ];
        for action in &actions {
            assert_eq!(decode_action(&encode_action(action)), Some(action.clone()));
        }
    }

    #[test]
    fn hostile_ids_never_decode_into_actions() {
        // Stale clicks, foreign events, and forged ids must all land on
        // the runner's ignore path, never on a dispatch.
        for id in [
            "",
            "noop",
            "open ",
            "open\u{1f}x",
            "quit\u{1f}",
            "qa",
            "qa\u{1f}p1",
            "qa\u{1f}p1\u{1f}not-a-number",
            "qa\u{1f}p1\u{1f}999",
            "qa\u{1f}p1\u{1f}300000\u{1f}extra",
            "qa\u{1f}p1\u{1f}p2\u{1f}300000",
            "undo",
            "del",
            "del\u{1fe9}",
            "keep\u{1fe9}",
        ] {
            assert_eq!(decode_action(id), None, "id: {id:?}");
        }
        // A forged bucket outside the four quick-add rows is refused even
        // though it parses as a number.
        assert_eq!(decode_action("qa\u{1f}p1\u{1f}60000"), None);
    }

    #[test]
    fn awkward_store_ids_still_round_trip() {
        // Colons, spaces, and unicode ride the id untouched; only the
        // separator itself is reserved (store ids are UUIDs).
        for id in ["a:b c", "pré", "550e8400-e29b-41d4-a716-446655440000"] {
            let action = TrayAction::Undo {
                project_id: id.into(),
            };
            assert_eq!(decode_action(&encode_action(&action)), Some(action));
        }
    }

    #[test]
    fn keep_ids_round_trip_outside_dispatch() {
        assert_eq!(parse_keep_id(&keep_id("e9")), Some("e9"));
        assert_eq!(parse_keep_id("keep"), None);
        assert_eq!(parse_keep_id("keep\u{1f}a\u{1f}b"), None);
        // Neither direction leaks into the other: keep ids never decode
        // as actions, and actions never parse as keep.
        assert_eq!(decode_action(&keep_id("e9")), None);
        assert_eq!(parse_keep_id(&encode_action(&TrayAction::Quit)), None);
    }

    #[test]
    fn empty_menu_holds_only_open_and_quit() {
        let items = build_native_menu(&MenuModel::default(), &HashMap::new());
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0],
            NativeMenuItem::Action {
                id: "open".to_string(),
                label: "Open TimeTrack".to_string(),
                enabled: true,
            }
        );
        assert_eq!(
            items[1],
            NativeMenuItem::Action {
                id: "quit".to_string(),
                label: "Quit".to_string(),
                enabled: true,
            }
        );
    }

    #[test]
    fn project_submenu_mirrors_the_linux_rows() {
        let mut snapshot = snapshot_with(vec![project("p1", "Work", false)], &[("p1", 3_600_000)]);
        snapshot.entries = vec![entry("e1", "p1", 900_000)];
        let model = build_menu_model(&snapshot);
        let items = build_native_menu(&model, &HashMap::new());
        assert_eq!(items.len(), 3);
        let NativeMenuItem::Submenu { label, items } = &items[0] else {
            panic!("first row is the project submenu: {:?}", items[0]);
        };
        assert_eq!(label, "Work");
        assert_eq!(
            submenu_labels(items),
            vec![
                "This week: 1h",
                "+5m",
                "+15m",
                "+30m",
                "+60m",
                "Undo quick-add",
                "Delete last entry (15m)",
            ]
        );
        // No quick-add this session: undo stays disabled.
        assert_eq!(
            items[5],
            NativeMenuItem::Action {
                id: encode_action(&TrayAction::Undo {
                    project_id: "p1".into()
                }),
                label: "Undo quick-add".to_string(),
                enabled: false,
            }
        );
        // The confirm pair states exactly what would go.
        let NativeMenuItem::Submenu { items: confirm, .. } = &items[6] else {
            panic!("delete row is a submenu: {:?}", items[6]);
        };
        assert_eq!(
            submenu_labels(confirm),
            vec!["Delete 15m from Work", "Keep it"]
        );
        assert_eq!(
            confirm[0],
            NativeMenuItem::Action {
                id: encode_action(&TrayAction::DeleteEntry {
                    entry_id: "e1".into(),
                    confirm_label: "Delete 15m from Work".into(),
                }),
                label: "Delete 15m from Work".to_string(),
                enabled: true,
            }
        );
    }

    #[test]
    fn undo_enables_once_this_session_quick_added() {
        let model = build_menu_model(&snapshot_with(
            vec![project("p1", "Work", false)],
            &[("p1", 0)],
        ));
        let undo = HashMap::from([("p1".to_string(), "e7".to_string())]);
        let items = build_native_menu(&model, &undo);
        let NativeMenuItem::Submenu { items, .. } = &items[0] else {
            panic!("first row is the project submenu");
        };
        assert!(matches!(
            &items[5],
            NativeMenuItem::Action { enabled: true, .. }
        ));
    }

    #[test]
    fn project_without_entries_shows_no_delete_row() {
        let model = build_menu_model(&snapshot_with(
            vec![project("p1", "Work", false)],
            &[("p1", 0)],
        ));
        let items = build_native_menu(&model, &HashMap::new());
        let NativeMenuItem::Submenu { items, .. } = &items[0] else {
            panic!("first row is the project submenu");
        };
        assert_eq!(
            items.last(),
            Some(&NativeMenuItem::Action {
                id: "noop".to_string(),
                label: "Nothing to delete".to_string(),
                enabled: false,
            })
        );
    }

    #[test]
    fn overflow_projects_group_under_more_projects() {
        let projects: Vec<ProjectView> = (0..MAX_PROJECTS + 2)
            .map(|i| project(&format!("p{i}"), &format!("P{i}"), false))
            .collect();
        let model = build_menu_model(&snapshot_with(projects, &[]));
        assert_eq!(model.overflow.len(), 2);
        let items = build_native_menu(&model, &HashMap::new());
        // Visible projects, then the overflow submenu, then Open and Quit.
        assert_eq!(items.len(), MAX_PROJECTS + 3);
        let NativeMenuItem::Submenu { label, items } = &items[MAX_PROJECTS] else {
            panic!("overflow groups under one submenu");
        };
        assert_eq!(label, "More projects");
        assert_eq!(items.len(), 2);
        assert!(matches!(items[0], NativeMenuItem::Submenu { .. }));
    }

    #[test]
    fn week_totals_come_from_the_aggregate() {
        // Entries may carry only recent ones; the header reads the service
        // aggregate like the Linux submenu does.
        let model = MenuModel {
            visible: vec![ProjectItem {
                id: "p1".into(),
                name: "Work".into(),
                week_ms: 90 * 60_000,
                last_entry: Some(LastEntry {
                    id: "e1".into(),
                    duration_ms: 5 * 60_000,
                }),
            }],
            overflow: Vec::new(),
        };
        let items = build_native_menu(&model, &HashMap::new());
        let NativeMenuItem::Submenu { items, .. } = &items[0] else {
            panic!("first row is the project submenu");
        };
        assert_eq!(
            items[0],
            NativeMenuItem::Action {
                id: "noop".to_string(),
                label: "This week: 1h 30m".to_string(),
                enabled: false,
            }
        );
    }

    #[test]
    fn ui_tick_is_responsive() {
        const {
            assert!(UI_TICK_MS > 0 && UI_TICK_MS <= 1_000);
        }
    }
}
