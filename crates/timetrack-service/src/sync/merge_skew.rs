/* service/sync/merge_skew.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Bounded clock-skew precedence for snapshot last-writer-wins merge (#213, ADR 0020).
//!
//! Timestamps more than `MAX_CLOCK_SKEW_MS` ahead of local `now_ms` are
//! *future-skewed*. For each record family (projects, entries, sources):
//! - Live candidates: non-skewed candidates compete by normal `(updated_at, device_id)`
//!   LWW; future-skewed live candidates only compete when no non-skewed live
//!   candidate exists for that id (so brand-new records on a skewed device still sync).
//! - Tombstones: non-skewed tombstones compete among themselves; a future-skewed
//!   tombstone never beats a non-skewed live record, and a non-skewed tombstone beats
//!   a future-skewed peer live version. A local live record whose own `updated_at`
//!   is ahead of the window (local clock jumped backward after an edit) is never
//!   deleted by tombstone resolution.
//! - Losing future-skewed live versions are journaled through the existing
//!   `ConflictPayload` mechanism; SQLite's `UNIQUE(kind, record_id, loser_updated_at,
//!   loser_device_id)` with `ON CONFLICT DO NOTHING` keeps repeated sync ticks
//!   idempotent in the persisted journal.

use std::cmp::Ordering;
use std::collections::BTreeSet;

use timetrack_store::{SyncConflictRow, Tombstone};

use super::merge::{
    FamilyContext, LiveCandidate, MAX_CLOCK_SKEW_MS, SyncRecord, TombCandidate, make_conflict_row,
};

/// Upper bound on `updated_at` / `deleted_at` counted as non-skewed at `now_ms`.
pub(super) fn skew_limit(now_ms: i64) -> i64 {
    now_ms.saturating_add(MAX_CLOCK_SKEW_MS)
}

fn short_hex(id: &str) -> String {
    id.chars().take(8).collect()
}

fn format_skew_ahead(delta_ms: i64) -> String {
    if delta_ms >= 86_400_000 {
        format!("{}d", delta_ms / 86_400_000)
    } else if delta_ms >= 3_600_000 {
        format!("{}h", delta_ms / 3_600_000)
    } else {
        format!("{}m", (delta_ms / 60_000).max(1))
    }
}

fn live_version_cmp<T>(a: &LiveCandidate<T>, b: &LiveCandidate<T>) -> Ordering {
    (a.updated_at, a.device_id.as_str()).cmp(&(b.updated_at, b.device_id.as_str()))
}

fn tomb_version_cmp(a: &TombCandidate, b: &TombCandidate) -> Ordering {
    (a.tombstone.deleted_at, a.tombstone.device_id.as_str())
        .cmp(&(b.tombstone.deleted_at, b.tombstone.device_id.as_str()))
}

/// Pick the winning live index: LWW among non-skewed candidates when any exist,
/// otherwise LWW among all (future-skewed) candidates so new records still sync.
pub(super) fn skew_live_winner<T>(cands: &[LiveCandidate<T>], now_ms: i64) -> Option<usize> {
    let limit = skew_limit(now_ms);
    let has_non_skewed = cands.iter().any(|c| c.updated_at <= limit);
    let mut best: Option<usize> = None;
    for (idx, cand) in cands.iter().enumerate() {
        if has_non_skewed && cand.updated_at > limit {
            continue;
        }
        if best.is_none_or(|b| live_version_cmp(cand, &cands[b]) == Ordering::Greater) {
            best = Some(idx);
        }
    }
    best
}

/// Pick the winning tombstone index among non-skewed tombstones when any exist.
pub(super) fn skew_tomb_winner(tombs: &[TombCandidate], now_ms: i64) -> Option<usize> {
    let limit = skew_limit(now_ms);
    let has_non_skewed = tombs.iter().any(|t| t.tombstone.deleted_at <= limit);
    let mut best: Option<usize> = None;
    for (idx, cand) in tombs.iter().enumerate() {
        if has_non_skewed && cand.tombstone.deleted_at > limit {
            continue;
        }
        if best.is_none_or(|b| tomb_version_cmp(cand, &tombs[b]) == Ordering::Greater) {
            best = Some(idx);
        }
    }
    best
}

/// Decide tombstone vs live precedence with skew bounds and local-store protection.
pub(super) fn skew_tomb_wins<T: SyncRecord>(
    tomb: Option<&TombCandidate>,
    live: Option<&LiveCandidate<T>>,
    local_rec: Option<&T>,
    now_ms: i64,
) -> bool {
    let Some(tc) = tomb else {
        return false;
    };
    // Local clock jumped backward after a local edit: never let a tombstone delete
    // this local live record merely because its local `updated_at` is ahead of now.
    if local_rec.is_some_and(|r| r.version().0 > skew_limit(now_ms)) {
        return false;
    }
    let Some(lc) = live else {
        return true;
    };
    let t_skewed = tc.tombstone.deleted_at > skew_limit(now_ms);
    let l_skewed = lc.updated_at > skew_limit(now_ms);
    match (t_skewed, l_skewed) {
        (true, false) => false,
        (false, true) => true,
        _ => {
            (tc.tombstone.deleted_at, tc.tombstone.device_id.as_str())
                .cmp(&(lc.updated_at, lc.device_id.as_str()))
                != Ordering::Less
        }
    }
}

/// Per-merge accumulator for bounded, non-duplicated skew warnings.
#[derive(Default)]
pub(super) struct SkewAudit {
    notice_keys: BTreeSet<(String, String, &'static str)>,
    notices: Vec<String>,
    all_skewed_new: BTreeSet<(String, String)>,
}

impl SkewAudit {
    fn note(&mut self, id: &str, device_id: &str, delta_ms: i64, tag: &'static str) {
        if self
            .notice_keys
            .insert((id.to_string(), device_id.to_string(), tag))
        {
            self.notices.push(format!(
                "record {} from device {} has a {tag} (+{}) in the future; kept non-skewed version",
                short_hex(id),
                short_hex(device_id),
                format_skew_ahead(delta_ms)
            ));
        }
    }

    pub(super) fn emit_warnings(&self, warnings: &mut Vec<String>) {
        const MAX_NOTICES: usize = 3;
        for notice in self.notices.iter().take(MAX_NOTICES) {
            warnings.push(notice.clone());
        }
        if self.notices.len() > MAX_NOTICES {
            warnings.push(format!(
                "{} more future-skewed record version(s) ignored in favour of non-skewed state",
                self.notices.len() - MAX_NOTICES
            ));
        }
        if !self.all_skewed_new.is_empty() {
            warnings.push(format!(
                "merged {} new future-dated record(s) with no non-skewed version via last-writer-wins",
                self.all_skewed_new.len()
            ));
        }
    }
}

fn push_conflict<'a, T: SyncRecord>(
    ctx: &FamilyContext<'_>,
    id: &str,
    loser: (i64, &'a str, &'a T),
    winner: (i64, &'a str),
    conflicts: &mut Vec<SyncConflictRow>,
) {
    if let Some(row) = make_conflict_row(
        ctx.kind,
        id,
        ctx.now_ms,
        loser.0,
        loser.1,
        winner.0,
        winner.1,
        &loser.2.conflict_payload(),
    ) {
        conflicts.push(row);
    }
}

/// Record warnings for future-skewed tombstones that were not adopted.
pub(super) fn skew_tombs_ignored(
    ctx: &FamilyContext<'_>,
    id: &str,
    tombs: &[TombCandidate],
    best_tomb_idx: Option<usize>,
    tomb_wins: bool,
    skew: &mut SkewAudit,
) {
    let limit = skew_limit(ctx.now_ms);
    for (idx, tc) in tombs.iter().enumerate() {
        if tc.tombstone.deleted_at <= limit {
            continue;
        }
        let adopted = tomb_wins && best_tomb_idx == Some(idx);
        if !adopted {
            skew.note(
                id,
                &tc.tombstone.device_id,
                tc.tombstone.deleted_at - ctx.now_ms,
                "tombstone timestamp",
            );
        }
    }
}

/// Journal and warn about future-skewed live versions losing to a winning tombstone.
pub(super) fn skew_losers_tomb<T: SyncRecord>(
    ctx: &FamilyContext<'_>,
    id: &str,
    t: &Tombstone,
    cands: &[LiveCandidate<T>],
    skew: &mut SkewAudit,
    conflicts: &mut Vec<SyncConflictRow>,
) {
    let limit = skew_limit(ctx.now_ms);
    for cand in cands {
        if cand.updated_at <= limit {
            continue;
        }
        skew.note(
            id,
            &cand.device_id,
            cand.updated_at - ctx.now_ms,
            "timestamp",
        );
        if cand.device_id != t.device_id {
            push_conflict(
                ctx,
                id,
                (cand.updated_at, &cand.device_id, &cand.value),
                (t.deleted_at, &t.device_id),
                conflicts,
            );
        }
    }
}

/// Journal and warn about future-skewed live versions losing to a non-skewed winner,
/// protect local skewed losers in the journal, and count all-skewed new records.
pub(super) fn skew_losers_live<T: SyncRecord>(
    ctx: &FamilyContext<'_>,
    id: &str,
    winner: &LiveCandidate<T>,
    cands: &[LiveCandidate<T>],
    local_rec: Option<&T>,
    skew: &mut SkewAudit,
    conflicts: &mut Vec<SyncConflictRow>,
) {
    let limit = skew_limit(ctx.now_ms);
    let all_skewed = !cands.is_empty() && cands.iter().all(|c| c.updated_at > limit);
    if all_skewed && local_rec.is_none() && winner.from_peer.is_some() {
        skew.all_skewed_new
            .insert((ctx.kind.to_string(), id.to_string()));
    }
    for cand in cands {
        if cand.updated_at <= limit
            || (cand.updated_at, cand.device_id.as_str())
                == (winner.updated_at, winner.device_id.as_str())
        {
            continue;
        }
        skew.note(
            id,
            &cand.device_id,
            cand.updated_at - ctx.now_ms,
            "timestamp",
        );
        if cand.from_peer.is_some()
            && cand.device_id != winner.device_id
            && !cand.value.content_eq(&winner.value)
        {
            push_conflict(
                ctx,
                id,
                (cand.updated_at, &cand.device_id, &cand.value),
                (winner.updated_at, &winner.device_id),
                conflicts,
            );
        }
    }
    if let Some(local_rec) = local_rec {
        let (l_ts, l_dev) = local_rec.version();
        if l_ts > limit
            && (l_ts, l_dev) != (winner.updated_at, winner.device_id.as_str())
            && l_dev != winner.device_id
            && !local_rec.content_eq(&winner.value)
        {
            push_conflict(
                ctx,
                id,
                (l_ts, l_dev, local_rec),
                (winner.updated_at, &winner.device_id),
                conflicts,
            );
        }
    }
}
