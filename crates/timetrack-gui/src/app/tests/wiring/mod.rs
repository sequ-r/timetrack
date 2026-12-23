//! Headless gpui wiring tests for the live `TimetrackView` window (#216).
//!
//! Each test opens the real `TimetrackView` root inside gpui's
//! `TestAppContext` / `VisualTestContext` (`#[gpui::test]`, headless
//! `TestWindow` + `NoopTextSystem`) — no Wayland/X11 display, no Sway, no
//! GPU, and no service socket. Service channels are plain in-memory
//! `std::sync::mpsc` channels created here: the view sends `Action`s to
//! `actions` (asserted on directly) and receives `Snapshot` / `Msg` from
//! `snap_tx` / `msg_tx` through its real `render` → `drain()` path.

use super::TimetrackView;
use super::dialogs::ActiveModal;
use super::export::ExportState;
use super::ime::ImeState;
use super::mouse::{MouseField, MouseState, x_for_displayed_offset};
use super::service::{Action, Msg};
use super::state::{EntryFilter, ServiceCache};
use super::tabs::Tab;
use super::testsupport::project;
use super::textline::Caret;
use super::theme::ThemePreference;
use super::update::{UpdateChannel, UpdateState};
use gpui::{
    Background, Bounds, Context, Entity, Modifiers, Pixels, Point, TestAppContext,
    VisualTestContext, point, px,
};
use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, Sender, SyncSender, TrySendError, channel, sync_channel};
use timetrack_proto::{EntrySource, EntryView, Snapshot, TotalsView};

mod bridge;
mod ime;
mod keys;
mod modals;
mod mouse;
mod render;

struct Rig {
    view: Entity<TimetrackView>,
    cx: VisualTestContext,
    actions: Receiver<Action>,
    snap_tx: SyncSender<Snapshot>,
    msg_tx: Option<Sender<Msg>>,
}

/// Timestamp of 2026-10-08 00:00 UTC (Thursday of ISO week 2026-W41).
fn anchor_day() -> i64 {
    super::testsupport::day_anchor("2026-10-08")
}

fn seeded_snapshot() -> Snapshot {
    let d1 = super::testsupport::day_anchor("2026-10-07");
    let d2 = anchor_day();
    let d0 = super::testsupport::day_anchor("2026-10-06");
    let hour = 3_600_000;
    let mut p1 = project("p1", "Work");
    p1.colour = Some(0xe05d65);
    let projects = vec![p1, project("p2", "Home"), {
        let mut old = project("p3", "Archive");
        old.archived = true;
        old
    }];
    let entries = vec![
        EntryView {
            id: "e1".into(),
            project_id: "p1".into(),
            description: "Focus block".into(),
            started_at: d1 + 9 * hour,
            ended_at: d1 + 10 * hour,
            source: EntrySource::QuickAdd,
            note: None,
        },
        EntryView {
            id: "e2".into(),
            project_id: "p2".into(),
            description: "Review PR".into(),
            started_at: d2 + 11 * hour,
            ended_at: d2 + 12 * hour,
            source: EntrySource::Manual,
            note: None,
        },
        EntryView {
            id: "e3".into(),
            project_id: "p1".into(),
            description: "Design sync".into(),
            started_at: d0 + 14 * hour,
            ended_at: d0 + 15 * hour,
            source: EntrySource::Manual,
            note: None,
        },
    ];
    let mut per_project = std::collections::BTreeMap::new();
    per_project.insert("p1".to_string(), 2 * hour);
    per_project.insert("p2".to_string(), hour);
    let totals = TotalsView {
        total_ms: 3 * hour,
        per_project,
        entry_count: 3,
    };
    Snapshot {
        projects,
        entries,
        week: totals.clone(),
        month: totals.clone(),
        all: totals,
        total_ms: 3 * hour,
        total_entries: 3,
        tz: "UTC".into(),
        revision: 7,
        ..Default::default()
    }
}

/// Two entries overlapping on `p1` (`e1`, `e2`), in UTC so time parsing works.
fn merge_snapshot() -> Snapshot {
    let mut s = super::testsupport::merge_snapshot();
    s.tz = "UTC".into();
    s
}

impl Rig {
    fn open(cx: &mut TestAppContext, snapshot: Snapshot) -> Self {
        Self::open_with_received(cx, snapshot, true)
    }

    fn open_connecting(cx: &mut TestAppContext) -> Self {
        Self::open_with_received(cx, Snapshot::default(), false)
    }

    fn open_with_received(
        cx: &mut TestAppContext,
        snapshot: Snapshot,
        snapshot_received: bool,
    ) -> Self {
        let (snap_tx, snapshots) = sync_channel(4);
        let (msg_tx, rx) = channel();
        let (action_tx, actions) = channel();
        cx.update(|app| app.set_reduce_motion(true));
        let (view, vcx) = cx.add_window_view(move |window, cx| {
            let view = TimetrackView {
                snapshots,
                rx,
                actions: action_tx,
                cache: ServiceCache {
                    snapshot,
                    snapshot_received,
                    ..Default::default()
                },
                status: None,
                pending_outcomes: VecDeque::new(),
                selected: 0,
                tab: Tab::Home,
                entry_filter: EntryFilter::default(),
                project_cursor: 0,
                entity: None,
                focus: cx.focus_handle(),
                modal: None,
                export: ExportState::new(anchor_day()),
                update: UpdateState {
                    channel: UpdateChannel::detect(),
                    disabled: true,
                    ..Default::default()
                },
                ime: ImeState::default(),
                mouse: MouseState::default(),
                theme_pref: ThemePreference::Dark,
                settings_open: false,
            };
            let focus = view.focus.clone();
            window.focus(&focus, cx);
            window.activate_window();
            view
        });
        let mut rig = Self {
            view,
            cx: vcx.clone(),
            actions,
            snap_tx,
            msg_tx: Some(msg_tx),
        };
        rig.draw();
        rig
    }

    fn draw(&mut self) {
        self.cx.update(|window, cx| window.draw(cx).clear(cx));
        self.cx.run_until_parked();
    }

    fn update<R>(
        &mut self,
        f: impl FnOnce(&mut TimetrackView, &mut Context<TimetrackView>) -> R,
    ) -> R {
        self.view.update(&mut self.cx, f)
    }

    fn read<R>(&self, f: impl FnOnce(&TimetrackView) -> R) -> R {
        self.cx.read(|app| f(self.view.read(app)))
    }

    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
    }

    fn key_event(&mut self, key: &str, key_char: Option<&str>, modifiers: Modifiers) {
        let keystroke = gpui::Keystroke {
            key: key.to_string(),
            key_char: key_char.map(str::to_string),
            modifiers,
        };
        self.cx.update(|window, cx| {
            window.dispatch_event(
                gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
                    keystroke,
                    is_held: false,
                    prefer_character_input: false,
                }),
                cx,
            );
        });
        self.cx.run_until_parked();
    }

    fn press(&mut self, key: &str, key_char: Option<&str>, modifiers: Modifiers) {
        let keystroke = gpui::Keystroke {
            key: key.to_string(),
            key_char: key_char.map(str::to_string),
            modifiers,
        };
        self.cx.update(|window, cx| {
            window.dispatch_keystroke(keystroke, cx);
        });
        self.cx.run_until_parked();
    }

    fn send_msg(&self, msg: Msg) {
        self.msg_tx
            .as_ref()
            .unwrap()
            .send(msg)
            .expect("message channel alive");
    }

    fn push_snapshot(&self, snap: Snapshot) {
        match self.snap_tx.try_send(snap) {
            Ok(()) | Err(TrySendError::Full(_)) => {}
            Err(TrySendError::Disconnected(_)) => panic!("snapshot channel disconnected"),
        }
    }

    fn take_action(&self) -> Option<Action> {
        self.actions.try_recv().ok()
    }

    fn assert_no_action(&self) {
        assert!(
            self.actions.try_recv().is_err(),
            "expected no service action to have been sent"
        );
    }

    fn field_bounds(&self, field: MouseField) -> Bounds<Pixels> {
        self.read(|v| v.mouse.field_bounds.get(&field).copied())
            .unwrap_or_else(|| panic!("field {field:?} has painted bounds"))
    }

    /// A window point just inside the character boundary for text byte
    /// offset `byte` in `field`, as painted on screen right now.
    fn point_at_text_byte(&mut self, field: MouseField, byte: usize) -> Point<Pixels> {
        let bounds = self.field_bounds(field);
        let (text, caret) = self
            .read(|v| {
                v.mouse_live_text(field)
                    .map(|(t, c)| (t.to_string(), c.clone()))
            })
            .expect("field has live text");
        let focused = self.read(|v| v.mouse_field_focused(field));
        let mapping_caret = if focused { caret } else { Caret::at_end(&text) };
        let byte = byte.min(text.len());
        // Fields paint the drawn string bare inside FieldHit, with no label
        // prepended inside its recorded bounds.
        let displayed = super::textline::render_with_caret(&text, &mapping_caret);
        let shown = super::textline::text_to_displayed_offset(&text, &mapping_caret, byte);
        self.cx.update(|window, _| {
            let x_left = x_for_displayed_offset(window, &displayed, shown).unwrap();
            let dx = if shown < displayed.len() {
                (x_left - px(1.)).max(px(0.))
            } else {
                x_left + px(1.)
            };
            point(bounds.left() + dx, bounds.center().y)
        })
    }

    /// Painted bounds of solid-background buttons (`height >= 20px`), in
    /// reading order (top-to-bottom, left-to-right), deduplicated.
    fn buttons_with_bg(&mut self, bg: Background) -> Vec<Bounds<Pixels>> {
        self.cx.update(|window, _| {
            let scale = window.scale_factor();
            let quads = window.painted_quads();
            let mut bounds: Vec<Bounds<Pixels>> = quads
                .iter()
                .filter(|q| q.background == bg)
                .map(|q| gpui::Bounds {
                    origin: point(
                        px(q.bounds.origin.x.0 / scale),
                        px(q.bounds.origin.y.0 / scale),
                    ),
                    size: gpui::size(
                        px(q.bounds.size.width.0 / scale),
                        px(q.bounds.size.height.0 / scale),
                    ),
                })
                .filter(|b| b.size.height >= px(12.) && b.size.width >= px(20.))
                .collect();
            bounds.sort_by(|a, b| {
                a.origin
                    .y
                    .partial_cmp(&b.origin.y)
                    .unwrap()
                    .then(a.origin.x.partial_cmp(&b.origin.x).unwrap())
            });
            bounds.dedup_by(|a, b| a.origin == b.origin && a.size == b.size);
            bounds
        })
    }

    fn close_modal(&mut self) {
        self.update(|v, cx| {
            v.modal = None;
            cx.notify();
        });
        self.draw();
    }

    fn modal_kind(&self) -> Option<&'static str> {
        self.read(|v| v.modal.as_ref().map(ActiveModal::kind))
    }
}
