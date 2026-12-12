/* gui/app/render/home_model.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Pure view-model builders for the Home tab and Settings sync/source cards,
//! decoupled from GPUI elements so layout data, sorting, filtering, and sync
//! formatting are unit-testable.

use super::super::state::{EntryFilter, ServiceCache, display_tz};
use timetrack_proto::{ProjectView, Snapshot};

/// Width of the per-project bar track on Home.
pub(crate) const PROJECT_BAR_TRACK_PX: f32 = 120.0;

/// Pure view model for the Home tab (and source/sync state reused in Settings).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct HomeViewModel {
    pub(crate) week_total_ms: i64,
    pub(crate) week_total_text: String,
    pub(crate) week_subtitle: String,
    pub(crate) over_24h_warning: Option<String>,
    pub(crate) sync_alert: Option<String>,
    pub(crate) quick_add_project_id: Option<String>,
    pub(crate) quick_add_project_name: String,
    pub(crate) quick_add_project_colour: Option<u32>,
    pub(crate) has_quick_add_to_undo: bool,
    pub(crate) suggestions: Vec<SuggestionRowVm>,
    pub(crate) sources: Vec<SourceRowVm>,
    pub(crate) sync: SyncBannerVm,
    pub(crate) projects: Vec<ProjectRowVm>,
    pub(crate) filter_line: Option<String>,
    pub(crate) entries: Vec<EntryRowVm>,
    pub(crate) empty_entries_message: &'static str,
    pub(crate) load_more_label: Option<String>,
}

/// View model for one pending calendar suggestion row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SuggestionRowVm {
    pub(crate) id: String,
    pub(crate) started_text: String,
    pub(crate) duration_text: String,
    pub(crate) title: String,
}

/// View model for one registered external source row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SourceRowVm {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) kind: String,
    pub(crate) locator: String,
    pub(crate) project_name: Option<String>,
    pub(crate) project_colour: Option<u32>,
    /// `Some(has_credential)` for CalDAV sources; `None` for other kinds.
    pub(crate) caldav_credential: Option<bool>,
}

/// View model for one sync peer row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SyncPeerRowVm {
    pub(crate) short_id: String,
    pub(crate) detail: String,
    /// `(label, is_quarantined)` when the peer is stale or quarantined.
    pub(crate) badge: Option<(&'static str, bool)>,
    pub(crate) warning: Option<String>,
}

/// View model for one unresolved sync conflict row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SyncConflictRowVm {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) description: String,
}

/// View model for the Settings folder-sync section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SyncBannerVm {
    Off,
    Enabled {
        show_repair: bool,
        summary_text: String,
        missing_key_warning: bool,
        needs_repair_warning: bool,
        error_text: Option<String>,
        peers: Vec<SyncPeerRowVm>,
        conflicts: Vec<SyncConflictRowVm>,
    },
}

/// View model for one per-project row in "THIS WEEK".
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ProjectRowVm {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) colour: Option<u32>,
    pub(crate) ms: i64,
    pub(crate) bar_width_px: f32,
    pub(crate) duration_text: String,
}

/// View model for one entry row in "RECENT".
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EntryRowVm {
    pub(crate) selected: bool,
    pub(crate) is_quick_add: bool,
    pub(crate) duration_text: String,
    pub(crate) project_name: String,
    pub(crate) project_colour: Option<u32>,
    pub(crate) label: String,
}

/// Short 8-character prefix for displaying a sync device id (#176).
pub(crate) fn short_device_id(id: &str) -> String {
    id.chars().take(8).collect()
}

/// Fixed local timestamp string (`YYYY-MM-DD HH:MM`) for sync status/conflicts.
pub(crate) fn format_sync_time(ms: i64, tz: &timetrack_core::Tz) -> String {
    if ms <= 0 {
        return "none".to_string();
    }
    let iso = timetrack_core::format_local_iso8601(ms, tz);
    match iso.split_once('T') {
        Some((date, time)) => format!("{date} {}", &time[..time.len().min(5)]),
        None => iso,
    }
}

/// Status badge for a sync peer when stale or quarantined (#175, #176).
pub(crate) fn peer_status_badge(peer: &timetrack_proto::SyncPeerView) -> Option<&'static str> {
    if peer.quarantined {
        Some("quarantined (>90d / behind compaction)")
    } else if peer.stale {
        Some("stale (>7d)")
    } else {
        None
    }
}

/// Bar fill width for one per-project row: longest fills the track.
pub(crate) fn bar_width(ms: i64, max_ms: i64) -> f32 {
    if max_ms <= 0 {
        return 0.0;
    }
    (ms.max(0) as f32 / max_ms as f32) * PROJECT_BAR_TRACK_PX
}

/// Snapshot indices of the entries a filter query keeps (#131).
pub(crate) fn filtered_entry_indices(snapshot: &Snapshot, query: &str) -> Vec<usize> {
    let needle = query.to_lowercase();
    if needle.is_empty() {
        return (0..snapshot.entries.len()).collect();
    }
    let project_name = |id: &str| -> &str {
        snapshot
            .projects
            .iter()
            .find(|p| p.id == id)
            .map_or("", |p| p.name.as_str())
    };
    snapshot
        .entries
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            timetrack_core::sanitize_display(&e.description)
                .to_lowercase()
                .contains(&needle)
                || timetrack_core::sanitize_display(project_name(&e.project_id))
                    .to_lowercase()
                    .contains(&needle)
                || e.note.as_deref().is_some_and(|n| {
                    timetrack_core::sanitize_display(n)
                        .to_lowercase()
                        .contains(&needle)
                })
        })
        .map(|(i, _)| i)
        .collect()
}

fn find_project<'a>(projects: &'a [ProjectView], id: &str) -> Option<&'a ProjectView> {
    projects.iter().find(|p| p.id == id)
}

/// Build the pure Home tab view model from the cached service state and view cursors.
pub(crate) fn build_home_model(
    cache: &ServiceCache,
    entry_filter: &EntryFilter,
    project_cursor: usize,
    selected: usize,
) -> HomeViewModel {
    let snap = &cache.snapshot;
    let tz = display_tz(snap);
    let week = &snap.week;
    let active_projects = cache.active_projects();
    let current_project = active_projects.get(project_cursor).copied();

    let week_subtitle = format!(
        "this week · {} {}",
        week.entry_count,
        if week.entry_count == 1 {
            "entry"
        } else {
            "entries"
        }
    );
    let over_24h_warning = (!snap.over_24h_days.is_empty())
        .then(|| format!("{} day(s) > 24h", snap.over_24h_days.len()));

    let suggestions = cache
        .suggestions
        .iter()
        .map(|s| SuggestionRowVm {
            id: s.id.clone(),
            started_text: timetrack_core::format_local_iso8601(s.started_at, &tz),
            duration_text: timetrack_core::format_duration(s.ended_at - s.started_at),
            title: timetrack_core::sanitize_display(&s.title),
        })
        .collect();

    let sources = cache
        .sources
        .iter()
        .map(|src| {
            let mapped = src
                .project_id
                .as_deref()
                .and_then(|pid| find_project(&snap.projects, pid));
            SourceRowVm {
                id: src.id.clone(),
                label: timetrack_core::sanitize_display(&src.label),
                kind: src.kind.clone(),
                locator: timetrack_core::sanitize_display(&src.locator),
                project_name: mapped
                    .map(|p| timetrack_core::sanitize_display(&p.name))
                    .or_else(|| src.project_id.clone()),
                project_colour: mapped.and_then(|p| p.colour),
                caldav_credential: (src.kind == "caldav").then_some(src.has_credential),
            }
        })
        .collect();

    let sync = build_sync_banner(cache, &tz);
    let sync_alert = match &sync {
        SyncBannerVm::Off => None,
        SyncBannerVm::Enabled {
            missing_key_warning,
            needs_repair_warning,
            error_text,
            conflicts,
            ..
        } => {
            if let Some(err) = error_text {
                Some(err.clone())
            } else if *missing_key_warning {
                Some("sync key missing — open Settings".into())
            } else if *needs_repair_warning {
                Some("sync repair needed — open Settings".into())
            } else if !conflicts.is_empty() {
                Some(format!(
                    "{} sync conflict(s) — open Settings",
                    conflicts.len()
                ))
            } else {
                None
            }
        }
    };

    let mut project_totals: Vec<(String, String, Option<u32>, i64)> = active_projects
        .iter()
        .map(|p| {
            (
                p.id.clone(),
                timetrack_core::sanitize_display(&p.name),
                p.colour,
                snap.week.per_project.get(&p.id).copied().unwrap_or(0),
            )
        })
        .collect();
    project_totals.sort_by(|a, b| b.3.cmp(&a.3).then_with(|| a.1.cmp(&b.1)));
    let max_ms = project_totals
        .iter()
        .map(|(_, _, _, ms)| *ms)
        .max()
        .unwrap_or(0);
    let projects = project_totals
        .into_iter()
        .map(|(id, name, colour, ms)| ProjectRowVm {
            id,
            name,
            colour,
            ms,
            bar_width_px: bar_width(ms, max_ms),
            duration_text: timetrack_core::format_duration(ms),
        })
        .collect();

    let visible = filtered_entry_indices(snap, &entry_filter.query);
    let filter_line = if !entry_filter.editing && !entry_filter.is_active() {
        None
    } else if entry_filter.editing {
        Some(format!(
            "/{}_ · enter keep · esc clear",
            timetrack_core::sanitize_display(&entry_filter.query),
        ))
    } else {
        Some(format!(
            "/{} · {}/{} shown · esc clear",
            timetrack_core::sanitize_display(&entry_filter.query),
            visible.len(),
            snap.entries.len(),
        ))
    };

    let entries = visible
        .into_iter()
        .enumerate()
        .map(|(pos, i)| {
            let e = &snap.entries[i];
            let proj = find_project(&snap.projects, &e.project_id);
            EntryRowVm {
                selected: pos == selected,
                is_quick_add: e.source == timetrack_proto::EntrySource::QuickAdd,
                duration_text: timetrack_core::format_duration(e.duration_ms()),
                project_name: proj
                    .map(|p| timetrack_core::sanitize_display(&p.name))
                    .unwrap_or_else(|| e.project_id.clone()),
                project_colour: proj.and_then(|p| p.colour),
                label: timetrack_core::sanitize_display(e.label()),
            }
        })
        .collect();

    let shown = snap.entries.len();
    let total = snap.total_entries;
    let load_more_label = (shown < total).then(|| format!("Load more ({shown}/{total})"));

    let has_quick_add_to_undo = snap
        .entries
        .iter()
        .any(|e| e.source == timetrack_proto::EntrySource::QuickAdd);

    HomeViewModel {
        week_total_ms: week.total_ms,
        week_total_text: timetrack_core::format_duration(week.total_ms),
        week_subtitle,
        over_24h_warning,
        sync_alert,
        quick_add_project_id: current_project.map(|p| p.id.clone()),
        quick_add_project_name: current_project
            .map(|p| timetrack_core::sanitize_display(&p.name))
            .unwrap_or_else(|| "no project".into()),
        quick_add_project_colour: current_project.and_then(|p| p.colour),
        has_quick_add_to_undo,
        suggestions,
        sources,
        sync,
        projects,
        filter_line,
        entries,
        empty_entries_message: if entry_filter.is_active() {
            "No matches — esc clears"
        } else {
            "No entries yet — press 1 or click 5m"
        },
        load_more_label,
    }
}

fn build_sync_banner(cache: &ServiceCache, tz: &timetrack_core::Tz) -> SyncBannerVm {
    let Some(status) = cache.sync_status.as_ref().filter(|s| s.enabled) else {
        return SyncBannerVm::Off;
    };
    let show_repair = status.needs_repair || status.peers.iter().any(|p| p.quarantined);
    let folder_label = status
        .folder
        .as_deref()
        .map(timetrack_core::sanitize_display)
        .unwrap_or_else(|| "(no folder)".to_string());
    let last_sync_label = match status.last_sync_at {
        Some(ts) => format_sync_time(ts, tz),
        None => "never".to_string(),
    };
    let mut summary_text = format!(
        "{folder_label} · {} · synced {last_sync_label}",
        short_device_id(&status.device_id)
    );
    if status.merged_through > 0 {
        summary_text.push_str(&format!(
            " · merged {}",
            format_sync_time(status.merged_through, tz)
        ));
    }
    if status.compacted_through > 0 {
        summary_text.push_str(&format!(
            " · compacted {}",
            format_sync_time(status.compacted_through, tz)
        ));
    }
    let error_text = status
        .last_error
        .as_ref()
        .map(|err| format!("sync error: {}", timetrack_core::sanitize_display(err)));
    let peers = status
        .peers
        .iter()
        .map(|peer| SyncPeerRowVm {
            short_id: short_device_id(&peer.device_id),
            detail: format!(
                "published {} · merged {}",
                format_sync_time(peer.last_published_at, tz),
                format_sync_time(peer.last_merged_through, tz)
            ),
            badge: peer_status_badge(peer).map(|label| (label, peer.quarantined)),
            warning: peer
                .last_warning
                .as_ref()
                .map(|w| timetrack_core::sanitize_display(w)),
        })
        .collect();
    let conflicts = cache
        .sync_conflicts
        .iter()
        .map(|conflict| {
            let meta = format!(
                "{} vs {}",
                short_device_id(&conflict.loser_device_id),
                short_device_id(&conflict.winner_device_id),
            );
            SyncConflictRowVm {
                id: conflict.id.clone(),
                kind: conflict.kind.clone(),
                description: format!(
                    "{} · {meta}",
                    timetrack_core::sanitize_display(&conflict.summary)
                ),
            }
        })
        .collect();

    SyncBannerVm::Enabled {
        show_repair,
        summary_text,
        missing_key_warning: !status.has_key,
        needs_repair_warning: status.needs_repair,
        error_text,
        peers,
        conflicts,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use timetrack_proto::{
        EntrySource, EntryView, ProjectView, SourceView, SuggestionView, SyncConflictView,
        SyncPeerView, SyncStatusView,
    };

    fn entry(id: &str, project: &str, description: &str, note: Option<&str>) -> EntryView {
        EntryView {
            id: id.into(),
            project_id: project.into(),
            description: description.into(),
            started_at: 0,
            ended_at: 60_000,
            source: EntrySource::Manual,
            note: note.map(str::to_string),
        }
    }

    fn project(id: &str, name: &str) -> ProjectView {
        ProjectView {
            id: id.into(),
            name: name.into(),
            colour: Some(0x3b9eff),
            archived: false,
        }
    }

    fn search_snapshot() -> Snapshot {
        Snapshot {
            entries: vec![
                entry("e0", "p1", "Review PR", None),
                entry("e1", "p1", "groceries", Some("weekly")),
                entry("e2", "p2", "misc", None),
            ],
            projects: vec![project("p1", "Deep Work"), project("p2", "Home")],
            ..Default::default()
        }
    }

    #[test]
    fn bars_fill_the_track_proportionally() {
        assert_eq!(bar_width(3_600_000, 3_600_000), PROJECT_BAR_TRACK_PX);
        assert_eq!(bar_width(1_800_000, 3_600_000), PROJECT_BAR_TRACK_PX / 2.0);
        assert_eq!(bar_width(0, 3_600_000), 0.0);
        assert_eq!(bar_width(0, 0), 0.0);
    }

    #[test]
    fn an_empty_query_keeps_every_entry_in_order() {
        let snap = search_snapshot();
        assert_eq!(filtered_entry_indices(&snap, ""), vec![0, 1, 2]);
    }

    #[test]
    fn the_filter_matches_description_project_and_note_case_insensitively() {
        let snap = search_snapshot();
        assert_eq!(filtered_entry_indices(&snap, "review"), vec![0]);
        assert_eq!(
            filtered_entry_indices(&snap, "DEEP"),
            vec![0, 1],
            "project name matches its entries"
        );
        assert_eq!(filtered_entry_indices(&snap, "Weekly"), vec![1]);
        assert!(filtered_entry_indices(&snap, "absent").is_empty());
    }

    #[test]
    fn the_filter_never_narrows_the_week_totals() {
        let mut snap = search_snapshot();
        snap.week.total_ms = 180_000;
        snap.week.entry_count = 3;
        let before = snap.week.clone();
        let kept = filtered_entry_indices(&snap, "review");
        assert_eq!(kept, vec![0]);
        assert_eq!(snap.week, before);
        assert_eq!(snap.week.total_ms, 180_000);
        assert_eq!(snap.week.entry_count, 3);
    }

    #[test]
    fn sync_display_helpers_format_ids_times_and_peer_badges() {
        assert_eq!(short_device_id("abcdef0123456789"), "abcdef01");
        assert_eq!(short_device_id("abc"), "abc");

        let utc = timetrack_core::Tz::utc();
        assert_eq!(format_sync_time(0, &utc), "none");
        let ms = 1_791_469_800_000;
        let formatted = format_sync_time(ms, &utc);
        assert!(formatted.contains(' '), "{formatted}");
        assert!(!formatted.contains('T'), "{formatted}");

        let base = SyncPeerView {
            device_id: "0123456789abcdef".into(),
            last_published_at: ms,
            last_merged_through: ms,
            last_seen_at: ms,
            quarantined: false,
            stale: false,
            last_warning: None,
        };
        assert_eq!(peer_status_badge(&base), None);

        let mut stale = base.clone();
        stale.stale = true;
        assert_eq!(peer_status_badge(&stale), Some("stale (>7d)"));

        let mut quar = stale;
        quar.quarantined = true;
        assert_eq!(
            peer_status_badge(&quar),
            Some("quarantined (>90d / behind compaction)")
        );
    }

    #[test]
    fn build_home_model_projects_totals_filters_and_sync_state() {
        let mut snap = search_snapshot();
        snap.tz = "UTC".into();
        snap.week.total_ms = 5_400_000;
        snap.week.entry_count = 1;
        snap.week.per_project.insert("p1".into(), 3_600_000);
        snap.week.per_project.insert("p2".into(), 1_800_000);
        snap.over_24h_days = vec![1_791_469_800_000];
        snap.total_entries = 10;
        snap.entries[0].source = EntrySource::QuickAdd;

        let cache = ServiceCache {
            snapshot: snap,
            suggestions: vec![SuggestionView {
                id: "sg1".into(),
                source_id: "src1".into(),
                external_uid: "uid-1".into(),
                kind: "event".into(),
                title: "Standup".into(),
                started_at: 1_791_469_800_000,
                ended_at: 1_791_471_600_000,
                status: "pending".into(),
                entry_id: None,
            }],
            sources: vec![SourceView {
                id: "src1".into(),
                kind: "caldav".into(),
                locator: "https://cal.example/".into(),
                project_id: Some("p1".into()),
                label: "Work Cal".into(),
                has_credential: false,
                username: Some("alice".into()),
            }],
            sync_status: Some(SyncStatusView {
                enabled: true,
                device_id: "0123456789abcdef".into(),
                folder: Some("/tmp/sync".into()),
                has_key: false,
                merged_through: 0,
                compacted_through: 0,
                last_sync_at: None,
                last_error: Some("disk full".into()),
                needs_repair: false,
                unresolved_conflicts: 1,
                peers: vec![SyncPeerView {
                    device_id: "fedcba9876543210".into(),
                    last_published_at: 0,
                    last_merged_through: 0,
                    last_seen_at: 0,
                    quarantined: true,
                    stale: false,
                    last_warning: Some("behind".into()),
                }],
            }),
            sync_conflicts: vec![SyncConflictView {
                id: "c1".into(),
                kind: "entry".into(),
                record_id: "e0".into(),
                recorded_at: 0,
                summary: "Review".into(),
                loser_device_id: "0123456789abcdef".into(),
                winner_device_id: "fedcba9876543210".into(),
                loser_updated_at: 0,
                winner_updated_at: 0,
                restored_at: None,
            }],
            snapshot_received: true,
        };
        let filter = EntryFilter {
            query: "deep".into(),
            editing: false,
        };
        let vm = build_home_model(&cache, &filter, 1, 1);
        assert_eq!(vm.week_subtitle, "this week · 1 entry");
        assert_eq!(vm.over_24h_warning.as_deref(), Some("1 day(s) > 24h"));
        assert_eq!(vm.sync_alert.as_deref(), Some("sync error: disk full"));
        assert_eq!(vm.quick_add_project_id.as_deref(), Some("p2"));
        assert_eq!(vm.quick_add_project_name, "Home");
        assert_eq!(vm.quick_add_project_colour, Some(0x3b9eff));
        assert!(vm.has_quick_add_to_undo);
        assert_eq!(vm.projects.len(), 2);
        assert_eq!(vm.projects[0].id, "p1");
        assert_eq!(vm.projects[0].name, "Deep Work");
        assert_eq!(vm.projects[0].colour, Some(0x3b9eff));
        assert_eq!(vm.projects[0].bar_width_px, PROJECT_BAR_TRACK_PX);
        assert_eq!(vm.projects[1].bar_width_px, PROJECT_BAR_TRACK_PX / 2.0);
        assert_eq!(vm.entries.len(), 2);
        assert!(!vm.entries[0].selected);
        assert!(vm.entries[0].is_quick_add);
        assert_eq!(vm.entries[0].project_colour, Some(0x3b9eff));
        assert!(vm.entries[1].selected);
        assert_eq!(
            vm.filter_line.as_deref(),
            Some("/deep · 2/3 shown · esc clear")
        );
        assert_eq!(vm.load_more_label.as_deref(), Some("Load more (3/10)"));
        assert_eq!(vm.sources[0].project_name.as_deref(), Some("Deep Work"));
        assert_eq!(vm.sources[0].project_colour, Some(0x3b9eff));
        assert_eq!(vm.sources[0].caldav_credential, Some(false));
        match vm.sync {
            SyncBannerVm::Enabled {
                show_repair,
                missing_key_warning,
                error_text,
                peers,
                conflicts,
                ..
            } => {
                assert!(show_repair);
                assert!(missing_key_warning);
                assert_eq!(error_text.as_deref(), Some("sync error: disk full"));
                assert_eq!(
                    peers[0].badge,
                    Some(("quarantined (>90d / behind compaction)", true))
                );
                assert_eq!(conflicts.len(), 1);
            }
            SyncBannerVm::Off => panic!("expected enabled sync banner"),
        }
    }
}
