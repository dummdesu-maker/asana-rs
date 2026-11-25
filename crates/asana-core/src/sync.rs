//! Delta-sync policy: event classification and refresh decisions.
//!
//! Kept free of I/O so the rules in SPEC3 section 4.5 can be tested directly.

use std::time::Duration;

use asana_api::Event;

/// Above this many changed tasks, a full container refresh is cheaper than
/// fetching each task individually.
pub const FULL_REFRESH_THRESHOLD: usize = 20;

/// Events grouped by what the cache must do with them.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DeltaEvents {
    /// Tasks whose detail should be refetched.
    pub changed: Vec<String>,
    /// Tasks deleted outright (also removed from every membership).
    pub deleted: Vec<String>,
    /// Tasks removed from the watched container only.
    pub removed: Vec<String>,
    /// Tasks restored from the trash.
    pub undeleted: Vec<String>,
    /// Tasks whose comment feed changed (story events hang off a task).
    pub story_tasks: Vec<String>,
    /// Whether a section structure change was observed.
    pub section_changed: bool,
}

impl DeltaEvents {
    /// Whether the delta is empty.
    pub fn is_empty(&self) -> bool {
        self.changed.is_empty()
            && self.deleted.is_empty()
            && self.removed.is_empty()
            && self.undeleted.is_empty()
            && self.story_tasks.is_empty()
            && !self.section_changed
    }

    /// Deduplicated list of task gids that need refetching.
    pub fn refetch_gids(&self) -> Vec<String> {
        let mut gids: Vec<String> = self
            .changed
            .iter()
            .chain(self.undeleted.iter())
            .cloned()
            .collect();
        gids.sort();
        gids.dedup();
        gids
    }
}

/// Classifies a page of events for the watched container.
pub fn classify(events: &[Event], container_gid: &str) -> DeltaEvents {
    let mut delta = DeltaEvents::default();

    for event in events {
        // Story events are only observable through the task they belong to, so
        // all of them (added, changed, deleted) mean "refresh that task's feed".
        if event
            .resource
            .as_ref()
            .and_then(|resource| resource.resource_type.as_deref())
            == Some("story")
        {
            if let Some(task_gid) = event
                .parent
                .as_ref()
                .and_then(|parent| parent.gid.as_deref())
            {
                delta.story_tasks.push(task_gid.to_string());
            }
            continue;
        }

        let action = event.action().unwrap_or_default();
        match action {
            "removed" => {
                if let Some(task_gid) = event.task_gid() {
                    let parent_matches = event
                        .parent
                        .as_ref()
                        .and_then(|parent| parent.gid.as_deref())
                        .map(|gid| gid == container_gid)
                        .unwrap_or(true);
                    if parent_matches {
                        delta.removed.push(task_gid.to_string());
                    }
                }
            }
            "deleted" => {
                if let Some(task_gid) = event.task_gid() {
                    delta.deleted.push(task_gid.to_string());
                }
            }
            "undeleted" => {
                if let Some(task_gid) = event.task_gid() {
                    delta.undeleted.push(task_gid.to_string());
                }
            }
            "added" | "changed" => match event.resource.as_ref() {
                Some(resource) if resource.resource_type.as_deref() == Some("section") => {
                    delta.section_changed = true;
                }
                Some(resource) if resource.resource_type.as_deref() == Some("task") => {
                    if let Some(gid) = resource.gid.clone() {
                        delta.changed.push(gid);
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    delta.changed.sort();
    delta.changed.dedup();
    delta.deleted.sort();
    delta.deleted.dedup();
    delta.removed.sort();
    delta.removed.dedup();
    delta.undeleted.sort();
    delta.undeleted.dedup();
    delta.story_tasks.sort();
    delta.story_tasks.dedup();
    delta
}

/// A sync token older than this is proactively discarded (Asana's hard limit is
/// 24 hours; we keep a 30 minute safety margin).
pub fn token_is_stale(updated_at_epoch: i64, now_epoch: i64, ttl: Duration) -> bool {
    let age = now_epoch - updated_at_epoch;
    age >= ttl.as_secs() as i64
}

/// Whether the delta is large enough that a full refresh beats per-task fetches.
pub fn needs_full_refresh(delta: &DeltaEvents) -> bool {
    delta.section_changed || delta.refetch_gids().len() > FULL_REFRESH_THRESHOLD
}

/// Default sync-token lifetime, matching the 23.5 hour pre-check.
pub const DEFAULT_TOKEN_TTL: Duration = Duration::from_secs(23 * 60 * 60 + 30 * 60);

/// Default poll cadence.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(60);

/// Spreads an interval by +/-10% (SPEC3 section 4.5).
///
/// `entropy` is advanced by the caller, which keeps this deterministic and
/// testable while still de-synchronising many clients.
pub fn jittered_interval(base: Duration, entropy: u64) -> Duration {
    let nanos = base.as_nanos() as u64;
    let span = nanos / 5;
    if nanos == 0 || span == 0 {
        return base;
    }
    let offset = (entropy % span) as i64 - (span / 2) as i64;
    Duration::from_nanos((nanos as i64 + offset).max(1) as u64)
}
