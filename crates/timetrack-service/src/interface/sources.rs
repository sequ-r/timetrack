/* service/interface/sources.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! External calendar sources, suggestions, credentials, and CalDAV discovery (§19).
//!
//! Fetched read-only in the service, cached as suggestions in the
//! store, and turned into entries only on confirm. Nothing here
//! writes back to a source, ever.

use timetrack_core as core;
use timetrack_core::{EntrySource, RuleError};
use timetrack_proto::{self as protocol, EntryView, ServiceError};
use timetrack_store::SqliteStore;

use crate::credentials::CredentialStore;

use super::{EntryService, lock, monotonic_persist_ts, refresh_tz};

impl EntryService {
    pub fn add_source(
        &self,
        kind: &str,
        locator: &str,
        project_id: Option<&str>,
        label: &str,
    ) -> Result<protocol::SourceView, ServiceError> {
        validate_source_identity(kind, locator)?;
        let g = lock(&self.inner);
        // Resolve before registering: a prefix names its project, and an
        // ambiguous one refuses before any row is written.
        let project_id = project_id
            .map(|pid| core::resolve_project_id(&g.data, pid))
            .transpose()?;
        let label = if label.trim().is_empty() {
            locator.rsplit('/').next().unwrap_or(locator)
        } else {
            label
        };
        let already = g
            .store
            .sources()
            .map_err(|e| ServiceError::Storage(e.to_string()))?
            .iter()
            .any(|s| s.kind == kind && s.locator == locator);
        let persist_ts = monotonic_persist_ts(&g.store, g.now_ms())?;
        let src = g
            .store
            .add_source(kind, locator, project_id.as_deref(), label, persist_ts)
            .map_err(|e| ServiceError::Storage(e.to_string()))?;
        let rev = if !already {
            Some(g.store.revision().unwrap_or(1))
        } else {
            None
        };
        drop(g);
        if let Some(rev) = rev {
            self.notify_changed(rev);
        }
        Ok(source_view(src))
    }

    /// Rewrite a source (#153): kind, locator, project mapping, and label
    /// are all replaced with the given state. The same validation as
    /// registration applies (bad kind, empty locator, a CalDAV password
    /// in the URL), plus the edit's own: the id must exist, and the new
    /// `(kind, locator)` must not belong to another source. An empty
    /// label re-derives from the locator, as in registration.
    pub fn update_source(
        &self,
        id: &str,
        kind: &str,
        locator: &str,
        project_id: Option<&str>,
        label: &str,
    ) -> Result<protocol::SourceView, ServiceError> {
        validate_source_identity(kind, locator)?;
        let g = lock(&self.inner);
        let current = resolve_source(&g.store, id)?;
        // Resolve before writing, as in registration.
        let project_id = project_id
            .map(|pid| core::resolve_project_id(&g.data, pid))
            .transpose()?;
        if g.store
            .sources()
            .map_err(|e| ServiceError::Storage(e.to_string()))?
            .iter()
            .any(|s| s.id != current.id && s.kind == kind && s.locator == locator)
        {
            return Err(ServiceError::Other(format!(
                "a {kind} source for '{locator}' already exists"
            )));
        }
        let label = if label.trim().is_empty() {
            locator.rsplit('/').next().unwrap_or(locator)
        } else {
            label
        };
        let persist_ts = monotonic_persist_ts(&g.store, g.now_ms())?;
        let src = g
            .store
            .update_source(
                &current.id,
                kind,
                locator,
                project_id.as_deref(),
                label,
                persist_ts,
            )
            .map_err(|e| ServiceError::Storage(e.to_string()))?
            .ok_or_else(|| ServiceError::Rule(RuleError::UnknownSource(id.to_string())))?;
        let rev = g.store.revision().unwrap_or(1);
        drop(g);
        self.notify_changed(rev);
        Ok(source_view(src))
    }

    pub fn sources(&self) -> Result<Vec<protocol::SourceView>, ServiceError> {
        let g = lock(&self.inner);
        Ok(g.store
            .sources()
            .map_err(|e| ServiceError::Storage(e.to_string()))?
            .into_iter()
            .map(source_view)
            .collect())
    }

    /// Fetch one source (or all), parse, and store new suggestions.
    /// Fetching never creates entries and never writes back.
    pub fn refresh_source(&self, id: Option<&str>) -> Result<protocol::RefreshView, ServiceError> {
        let (tz, targets, credentials, now) = {
            let mut g = lock(&self.inner);
            refresh_tz(&mut g);
            let targets: Vec<_> = match id {
                Some(want) => vec![resolve_source(&g.store, want)?],
                None => g
                    .store
                    .sources()
                    .map_err(|e| ServiceError::Storage(e.to_string()))?,
            };
            (g.tz.clone(), targets, g.credentials.clone(), g.now_ms())
        };
        let mut total = protocol::RefreshView::default();
        // Suggestions are actionable near-term: expand recurrences a
        // month back (just-missed meetings still get logged) and a
        // quarter ahead, nothing further in either direction.
        let (from_ms, until_ms) = (now - 31 * 86_400_000, now + 93 * 86_400_000);
        for src in &targets {
            if src.kind == "caldav" {
                let tally = self.refresh_caldav_source(src, &tz, from_ms, until_ms)?;
                total.fetched += tally.fetched;
                total.inserted += tally.inserted;
                total.skipped += tally.skipped;
                total.updated += tally.updated;
                total.withdrawn += tally.withdrawn;
                extend_skip_reasons(&mut total.skip_reasons, &tally.skip_reasons);
                continue;
            }
            for text in fetch_source_texts(src, &*credentials)? {
                let parsed =
                    core::parse_ics_in_window(&text, &tz, from_ms, until_ms).map_err(|_| {
                        ServiceError::Other(format!("{} is not an iCalendar file", src.locator))
                    })?;
                total.fetched += parsed.items.len();
                total.skipped += parsed.skipped;
                extend_skip_reasons(&mut total.skip_reasons, &parsed.skip_reasons);
                let g = lock(&self.inner);
                let ts = g.now_ms();
                total.inserted += g
                    .store
                    .upsert_suggestions(&src.id, &parsed.items, ts)
                    .map_err(|e| ServiceError::Storage(e.to_string()))?;
            }
        }
        Ok(total)
    }

    /// Refresh one CalDAV source incrementally (#151): fetch only what
    /// changed since the stored sync state, reconcile each changed
    /// resource into pending suggestions, withdraw what the server
    /// deleted, and record the new state last — the token/CTag claims
    /// "seen it all", so it must never get ahead of the data.
    ///
    /// Every fetched body parses before anything is stored, so a
    /// corrupt resource fails the refresh with the previous state
    /// untouched instead of half-applying it.
    fn refresh_caldav_source(
        &self,
        src: &timetrack_store::ExternalSource,
        tz: &core::Tz,
        from_ms: i64,
        until_ms: i64,
    ) -> Result<protocol::RefreshView, ServiceError> {
        // The fetch matrix (#149): a stored credential authenticates,
        // and only a source without one reads the headless fallback.
        let credentials = lock(&self.inner).credentials.clone();
        let env_password = std::env::var("TIMETRACK_CALDAV_PASSWORD").ok();
        let auth = crate::credentials::resolve_caldav_auth(
            src.cred_ref.as_deref(),
            src.cred_username.as_deref(),
            &src.locator,
            &|reference| credentials.get(reference),
            env_password.as_deref(),
        )
        .map_err(ServiceError::Other)?;
        let (state, known) = {
            let g = lock(&self.inner);
            let state = g
                .store
                .caldav_sync_state(&src.id)
                .map_err(|e| ServiceError::Storage(e.to_string()))?
                .unwrap_or_default();
            let known = g
                .store
                .caldav_resources(&src.id)
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            (state, known)
        };
        // Off the state lock: the fetch is network I/O.
        let outcome = crate::caldav::fetch_calendar_incremental(
            &src.locator,
            auth.as_ref().map(|(u, p)| (u.as_str(), p.as_str())),
            &crate::caldav::SyncState {
                sync_token: state.sync_token,
                ctag: state.ctag,
            },
            &known
                .iter()
                .map(|k| crate::caldav::StoredValidator {
                    href: k.href.clone(),
                    etag: k.etag.clone(),
                    content_hash: k.content_hash.clone(),
                })
                .collect::<Vec<_>>(),
        )
        .map_err(ServiceError::Other)?;
        let mut parsed_all = Vec::with_capacity(outcome.fetched.len());
        for resource in &outcome.fetched {
            let parsed =
                core::parse_ics_in_window(&resource.body, tz, from_ms, until_ms).map_err(|_| {
                    ServiceError::Other(format!("{} is not an iCalendar file", resource.href))
                })?;
            parsed_all.push((resource, parsed));
        }
        let mut tally = protocol::RefreshView::default();
        let g = lock(&self.inner);
        let ts = g.now_ms();
        for (resource, parsed) in &parsed_all {
            tally.fetched += parsed.items.len();
            tally.skipped += parsed.skipped;
            extend_skip_reasons(&mut tally.skip_reasons, &parsed.skip_reasons);
            let counts = g
                .store
                .reconcile_caldav_resource(&src.id, &resource.href, &parsed.items, ts)
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            tally.inserted += counts.inserted;
            tally.updated += counts.updated;
            tally.withdrawn += counts.withdrawn;
            g.store
                .upsert_caldav_resource(
                    &src.id,
                    &resource.href,
                    resource.etag.as_deref(),
                    Some(&resource.content_hash),
                    ts,
                )
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
        }
        for validator in &outcome.refreshed {
            g.store
                .upsert_caldav_resource(
                    &src.id,
                    &validator.href,
                    validator.etag.as_deref(),
                    validator.content_hash.as_deref(),
                    ts,
                )
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
        }
        for href in &outcome.removed_hrefs {
            tally.withdrawn += g
                .store
                .withdraw_caldav_resource(&src.id, href)
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
        }
        g.store
            .set_caldav_sync_state(
                &src.id,
                outcome.sync_token.as_deref(),
                outcome.ctag.as_deref(),
                ts,
            )
            .map_err(|e| ServiceError::Storage(e.to_string()))?;
        Ok(tally)
    }

    pub fn suggestions(&self) -> Result<Vec<protocol::SuggestionView>, ServiceError> {
        let g = lock(&self.inner);
        Ok(g.store
            .suggestions(true)
            .map_err(|e| ServiceError::Storage(e.to_string()))?
            .into_iter()
            .map(suggestion_view)
            .collect())
    }

    /// Confirm a pending suggestion into a real `External` entry. The
    /// suggestion is claimed first (pending -> confirmed), so a racing
    /// second confirm refuses instead of double-creating.
    pub fn confirm_suggestion(
        &self,
        id: &str,
        project_id: Option<&str>,
    ) -> Result<EntryView, ServiceError> {
        let (suggestion, fallback_project) = {
            let g = lock(&self.inner);
            let suggestion = g
                .store
                .suggestion(id)
                .map_err(|e| ServiceError::Storage(e.to_string()))?
                .ok_or_else(|| ServiceError::Other(format!("no suggestion with id '{id}'")))?;
            if suggestion.status != "pending" {
                return Err(ServiceError::Other(format!(
                    "suggestion '{id}' is already {}",
                    suggestion.status
                )));
            }
            let source_project = g
                .store
                .source(&suggestion.source_id)
                .map_err(|e| ServiceError::Storage(e.to_string()))?
                .and_then(|s| s.project_id);
            // Resolve the override — or validate the mapped/first-active
            // fallback — before the suggestion is claimed, so a bad
            // project refuses with the suggestion still pending.
            let fallback = match project_id {
                Some(pid) => core::resolve_project_id(&g.data, pid)?,
                None => {
                    let candidate = source_project
                        .or_else(|| {
                            g.data
                                .projects
                                .iter()
                                .find(|p| !p.archived)
                                .map(|p| p.id.clone())
                        })
                        .ok_or_else(|| ServiceError::Other("no project to confirm into".into()))?;
                    // A stored mapping can dangle when its project was
                    // deleted after the source was registered: refuse
                    // before the claim, not after.
                    core::resolve_project_id(&g.data, &candidate)?
                }
            };
            (suggestion, fallback)
        };
        {
            let g = lock(&self.inner);
            let claimed = g
                .store
                .decide_suggestion(id, "confirmed", None, g.now_ms())
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            if !claimed {
                return Err(ServiceError::Other(format!(
                    "suggestion '{id}' is already decided"
                )));
            }
        }
        let entry = self.create_entry_in_place(|s, ids, _| {
            core::create_entry_from(
                s,
                ids,
                &fallback_project,
                &suggestion.title,
                suggestion.started_at,
                suggestion.ended_at,
                EntrySource::External,
            )
        })?;
        let view = protocol::entry_to_view(&entry);
        let g = lock(&self.inner);
        g.store
            .link_confirmed_entry(
                id,
                &entry.id,
                &suggestion.source_id,
                &suggestion.external_uid,
                suggestion.started_at,
            )
            .map_err(|e| ServiceError::Storage(e.to_string()))?;
        Ok(view)
    }

    /// Dismiss a pending suggestion locally.
    ///
    /// Dismissals intentionally remain per-device (ADR 0020, #174): what one
    /// machine dismisses, another machine may still suggest independently.
    pub fn dismiss_suggestion(&self, id: &str) -> Result<(), ServiceError> {
        let g = lock(&self.inner);
        let decided = g
            .store
            .decide_suggestion(id, "dismissed", None, g.now_ms())
            .map_err(|e| ServiceError::Storage(e.to_string()))?;
        if decided {
            Ok(())
        } else {
            Err(ServiceError::Other(format!(
                "suggestion '{id}' is not pending"
            )))
        }
    }

    // --- source credentials (#149) ---
    //
    // The secret goes to the OS store; SQLite keeps only the reference
    // and the login name. The same operations the future GUI source
    // editor will call.

    /// Store (or replace) a source's secret in the OS credential store.
    /// An empty `username` falls back to the locator's userinfo, so a
    /// `https://user@host/…` source needs no `--username`; a locator
    /// without one refuses until a name is given.
    pub fn set_source_credential(
        &self,
        id: &str,
        username: &str,
        secret: &str,
    ) -> Result<protocol::SourceView, ServiceError> {
        if secret.is_empty() {
            return Err(ServiceError::Other(
                "the credential is empty; pass the secret on stdin".into(),
            ));
        }
        let (source, reference) = {
            let g = lock(&self.inner);
            let source = resolve_source(&g.store, id)?;
            let reference = crate::credentials::credential_ref(&source.id);
            (source, reference)
        };
        let username = if username.trim().is_empty() {
            let (_, locator_user) =
                crate::caldav::split_userinfo(&source.locator).map_err(ServiceError::Other)?;
            locator_user.ok_or_else(|| {
                ServiceError::Other(format!(
                    "source '{}' names no user; pass --username <name>",
                    source.id
                ))
            })?
        } else {
            username.to_string()
        };
        // The fallible external write first: when the OS store refuses,
        // the database is untouched and the source keeps working as
        // before (env fallback included).
        let credentials = lock(&self.inner).credentials.clone();
        credentials
            .set(&reference, secret)
            .map_err(|e| ServiceError::Other(e.to_string()))?;
        let recorded = lock(&self.inner)
            .store
            .set_source_credential_ref(&source.id, &reference, &username)
            .map_err(|e| ServiceError::Storage(e.to_string()))?;
        if !recorded {
            // The source vanished between the lookup and the write (a
            // racing remove): roll the orphaned OS entry back so no
            // unreachable secret is left behind.
            let _ = credentials.delete(&reference);
            return Err(ServiceError::Rule(RuleError::UnknownSource(
                source.id.clone(),
            )));
        }
        if let Some(old_ref) = source.cred_ref.as_deref()
            && old_ref != reference
        {
            let _ = credentials.delete(old_ref);
        }
        let view = self
            .sources()?
            .into_iter()
            .find(|s| s.id == source.id)
            .ok_or_else(|| ServiceError::Rule(RuleError::UnknownSource(source.id.clone())))?;
        self.notify_current_revision();
        Ok(view)
    }

    /// Forget a source's credential: the OS entry is deleted first, and
    /// the reference is cleared only after, so a failed delete leaves
    /// the source exactly as it was. Removing what was never set is a
    /// no-op returning the source unchanged.
    pub fn remove_source_credential(&self, id: &str) -> Result<protocol::SourceView, ServiceError> {
        let source = {
            let g = lock(&self.inner);
            resolve_source(&g.store, id)?
        };
        let changed = source.cred_ref.is_some();
        if let Some(reference) = source.cred_ref {
            lock(&self.inner)
                .credentials
                .clone()
                .delete(&reference)
                .map_err(|e| ServiceError::Other(e.to_string()))?;
            lock(&self.inner)
                .store
                .clear_source_credential_ref(&source.id)
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
        }
        let view = self
            .sources()?
            .into_iter()
            .find(|s| s.id == source.id)
            .ok_or_else(|| ServiceError::Rule(RuleError::UnknownSource(source.id.clone())))?;
        if changed {
            self.notify_current_revision();
        }
        Ok(view)
    }

    /// Delete a source, its still-pending suggestions, and its OS
    /// credential (#153), leaving a `kind="source"` tombstone (#172).
    /// Decided suggestions stay as history, and confirmed entries stay
    /// — they are tracked time, not suggestions. The credential purge is
    /// best-effort: when the store does not answer, the row (the app's
    /// only reference to the secret) is still removed, and the
    /// unreachable orphan is noted on stderr.
    pub fn remove_source(&self, id: &str) -> Result<(), ServiceError> {
        let source = {
            let g = lock(&self.inner);
            resolve_source(&g.store, id)?
        };
        if let Some(reference) = source.cred_ref
            && let Err(e) = lock(&self.inner).credentials.clone().delete(&reference)
        {
            eprintln!(
                "timetrack-service: removing source '{}' left its OS credential behind ({e}); \
                 delete it in your key manager",
                source.id
            );
        }
        let removed = {
            let g = lock(&self.inner);
            let persist_ts = monotonic_persist_ts(&g.store, g.now_ms())?;
            g.store
                .remove_source(&source.id, persist_ts)
                .map_err(|e| ServiceError::Storage(e.to_string()))?
        };
        if removed {
            self.notify_current_revision();
            Ok(())
        } else {
            Err(ServiceError::Rule(RuleError::UnknownSource(source.id)))
        }
    }

    /// Discover an account's CalDAV collections from a server,
    /// account, principal, or home URL (#150), so the user can pick
    /// collections without hand-constructing URLs. Read-only end to
    /// end: discovery sends `PROPFIND`/`GET` only and registers
    /// nothing — each found URL becomes a source through `add_source`.
    ///
    /// Authentication follows the fetch matrix (#149): `source_id`
    /// lends a registered source's stored credential (and username),
    /// falling back to `TIMETRACK_CALDAV_PASSWORD` only when that
    /// source holds none; without a source the endpoint's userinfo
    /// and the same env fallback apply.
    pub fn discover_caldav(
        &self,
        endpoint: &str,
        source_id: Option<&str>,
    ) -> Result<Vec<protocol::CaldavCollectionView>, ServiceError> {
        if endpoint.trim().is_empty() {
            return Err(ServiceError::Other(
                "discovery needs a server or account URL".into(),
            ));
        }
        // Refuses an embedded password and non-HTTPS endpoints, exactly
        // as registration does.
        let (url, _) = crate::caldav::split_userinfo(endpoint).map_err(ServiceError::Other)?;
        if !crate::caldav::is_allowed_caldav_url(&url) {
            return Err(ServiceError::Other(
                "CalDAV discovery requires HTTPS (http:// is allowed only for loopback hosts)"
                    .into(),
            ));
        }
        let (cred_ref, cred_username) = match source_id {
            Some(id) => {
                let source = resolve_source(&lock(&self.inner).store, id)?;
                (source.cred_ref, source.cred_username)
            }
            None => (None, None),
        };
        let credentials = lock(&self.inner).credentials.clone();
        let env_password = std::env::var("TIMETRACK_CALDAV_PASSWORD").ok();
        let auth = crate::credentials::resolve_caldav_auth(
            cred_ref.as_deref(),
            cred_username.as_deref(),
            endpoint,
            &|reference| credentials.get(reference),
            env_password.as_deref(),
        )
        .map_err(ServiceError::Other)?;
        let auth = auth.as_ref().map(|(u, p)| (u.as_str(), p.as_str()));
        // Off the state lock: discovery is network I/O, and the lock
        // is only needed to resolve the credential above.
        let found =
            crate::caldav::discover_collections(endpoint, auth).map_err(ServiceError::Other)?;
        Ok(found
            .into_iter()
            .map(|c| protocol::CaldavCollectionView {
                url: c.url,
                display_name: c.display_name,
                components: c.components,
            })
            .collect())
    }
}

/// Append skip explanations up to the overall MAX_SKIP_REASONS cap;
/// skipped counts stay exact beyond it.
fn extend_skip_reasons(into: &mut Vec<String>, reasons: &[String]) {
    let room = core::MAX_SKIP_REASONS.saturating_sub(into.len());
    into.extend(reasons.iter().take(room).cloned());
}

/// Resolve an external source id or unique prefix against the store (#172).
fn resolve_source(
    store: &SqliteStore,
    want: &str,
) -> Result<timetrack_store::ExternalSource, ServiceError> {
    let all = store
        .sources()
        .map_err(|e| ServiceError::Storage(e.to_string()))?;
    let resolved = core::resolve_source_id(want, all.iter().map(|s| s.id.as_str()))?;
    all.into_iter()
        .find(|s| s.id == resolved)
        .ok_or_else(|| ServiceError::Rule(RuleError::UnknownSource(want.to_string())))
}

/// What registration and editing agree a source's identity must be
/// (#153): a known kind, no password smuggled into a CalDAV URL, and a
/// non-blank locator. One function so the two paths can never refuse
/// differently.
fn validate_source_identity(kind: &str, locator: &str) -> Result<(), ServiceError> {
    if kind != "ics_file" && kind != "ics_url" && kind != "caldav" {
        return Err(ServiceError::Other(format!(
            "unknown source kind '{kind}' (use ics_file, ics_url, or caldav)"
        )));
    }
    if locator.trim().is_empty() {
        return Err(ServiceError::Other(
            "a source needs a file path or URL".into(),
        ));
    }
    if kind == "caldav" {
        let (url, _) = crate::caldav::split_userinfo(locator).map_err(ServiceError::Other)?;
        if !crate::caldav::is_allowed_caldav_url(&url) {
            return Err(ServiceError::Other(
                "CalDAV sources require HTTPS (http:// is allowed only for loopback hosts)".into(),
            ));
        }
    }
    Ok(())
}

fn source_view(s: timetrack_store::ExternalSource) -> protocol::SourceView {
    protocol::SourceView {
        id: s.id,
        kind: s.kind,
        locator: s.locator,
        project_id: s.project_id,
        label: s.label,
        has_credential: s.cred_ref.is_some(),
        username: s.cred_username,
    }
}

fn suggestion_view(s: timetrack_store::Suggestion) -> protocol::SuggestionView {
    protocol::SuggestionView {
        id: s.id,
        source_id: s.source_id,
        external_uid: s.external_uid,
        kind: s.kind,
        title: s.title,
        started_at: s.started_at,
        ended_at: s.ended_at,
        status: s.status,
        entry_id: s.entry_id,
    }
}

/// Read one source's calendar texts: a file from disk, an HTTPS GET
/// under a hard byte cap and a 15 s timeout (the update check's terms),
/// or every `.ics` resource in a CalDAV collection. Read-only by
/// construction — nothing here can write back.
///
/// A CalDAV source with a stored credential authenticates with it
/// (#149); one without falls back to `TIMETRACK_CALDAV_PASSWORD`, the
/// documented escape for headless setups.
fn fetch_source_texts(
    src: &timetrack_store::ExternalSource,
    credentials: &dyn CredentialStore,
) -> Result<Vec<String>, ServiceError> {
    const MAX_BYTES: u64 = 8 * 1024 * 1024;
    match src.kind.as_str() {
        "ics_file" => {
            let text = std::fs::read_to_string(&src.locator)
                .map_err(|e| ServiceError::Other(format!("could not read {}: {e}", src.locator)))?;
            if text.len() as u64 > MAX_BYTES {
                return Err(ServiceError::Other(format!(
                    "{} exceeds the {MAX_BYTES}-byte calendar cap",
                    src.locator
                )));
            }
            Ok(vec![text])
        }
        "caldav" => {
            if src.cred_ref.is_none() {
                return crate::caldav::fetch_calendar(&src.locator).map_err(ServiceError::Other);
            }
            let auth = crate::credentials::resolve_caldav_auth(
                src.cred_ref.as_deref(),
                src.cred_username.as_deref(),
                &src.locator,
                &|reference| credentials.get(reference),
                None,
            )
            .map_err(ServiceError::Other)?;
            let auth = auth.as_ref().map(|(u, p)| (u.as_str(), p.as_str()));
            crate::caldav::fetch_calendar_with_auth(&src.locator, auth).map_err(ServiceError::Other)
        }
        "ics_url" => {
            use std::io::Read;
            let agent: ureq::Agent = ureq::Agent::config_builder()
                .timeout_global(Some(std::time::Duration::from_secs(15)))
                .build()
                .into();
            let mut response = agent
                .get(&src.locator)
                .call()
                .map_err(|e| ServiceError::Other(format!("fetch {} failed: {e}", src.locator)))?;
            let mut bytes = Vec::new();
            response
                .body_mut()
                .as_reader()
                .take(MAX_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| ServiceError::Other(format!("fetch {} failed: {e}", src.locator)))?;
            if bytes.len() as u64 > MAX_BYTES {
                return Err(ServiceError::Other(format!(
                    "{} exceeds the {MAX_BYTES}-byte calendar cap",
                    src.locator
                )));
            }
            String::from_utf8(bytes)
                .map(|t| vec![t])
                .map_err(|_| ServiceError::Other(format!("{} is not UTF-8 text", src.locator)))
        }
        other => Err(ServiceError::Other(format!(
            "unknown source kind '{other}'"
        ))),
    }
}
