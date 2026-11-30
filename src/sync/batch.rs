use std::{
    collections::{HashMap, HashSet},
    sync::atomic::Ordering,
    time::Duration,
};

use tokio::time::Instant;

use super::{WatcherDiagnostics, LOCKED_FILE_RETRY_MS, MAX_LOCKED_RETRIES, MAX_PENDING_PATHS};

#[derive(Debug)]
pub(super) enum FsSignal {
    Batch(Vec<ClassifiedChange>),
    Rescan,
}

#[derive(Debug, Clone)]
pub(super) enum ClassifiedChange {
    Md(String),
    Html(String),
    DirCreatedOrRenamed(String),
    DirRemovedOrRenamed(String),
}

#[derive(Default)]
pub(super) struct PendingBatch {
    pub(super) md_paths: HashSet<String>,
    pub(super) html_paths: HashSet<String>,
    pub(super) dir_created_or_renamed: HashSet<String>,
    pub(super) dir_removed_or_renamed: HashSet<String>,
    pub(super) html_changed: bool,
    pub(super) need_full_rescan: bool,
    pub(super) first_event_at: Option<Instant>,
    pub(super) flush_at: Option<Instant>,
}

impl PendingBatch {
    pub(super) fn is_empty(&self) -> bool {
        !self.need_full_rescan
            && !self.html_changed
            && self.md_paths.is_empty()
            && self.html_paths.is_empty()
            && self.dir_created_or_renamed.is_empty()
            && self.dir_removed_or_renamed.is_empty()
    }

    pub(super) fn tracked_len(&self) -> usize {
        self.md_paths.len()
            + self.html_paths.len()
            + self.dir_created_or_renamed.len()
            + self.dir_removed_or_renamed.len()
    }

    pub(super) fn bump_deadline(&mut self, now: Instant, debounce: Duration, max_wait: Duration) {
        let first = *self.first_event_at.get_or_insert(now);
        let desired = now + debounce;
        let cap = first + max_wait;
        let next = desired.min(cap);
        self.flush_at = Some(match self.flush_at {
            Some(prev) => prev.max(next).min(cap),
            None => next,
        });
    }

    pub(super) fn mark_full_rescan(
        &mut self,
        now: Instant,
        debounce: Duration,
        max_wait: Duration,
    ) {
        self.need_full_rescan = true;
        self.md_paths.clear();
        self.html_paths.clear();
        self.dir_created_or_renamed.clear();
        self.dir_removed_or_renamed.clear();
        self.shrink_if_oversized();
        self.bump_deadline(now, debounce, max_wait);
    }

    pub(super) fn push_signal(
        &mut self,
        sig: FsSignal,
        now: Instant,
        debounce: Duration,
        max_wait: Duration,
        diag: &WatcherDiagnostics,
    ) {
        match sig {
            FsSignal::Rescan => {
                diag.rescan_events.fetch_add(1, Ordering::Relaxed);
                self.mark_full_rescan(now, debounce, max_wait);
            }
            FsSignal::Batch(changes) => {
                if self.need_full_rescan {
                    self.bump_deadline(now, debounce, max_wait);
                    return;
                }
                for ch in changes {
                    match ch {
                        ClassifiedChange::Md(p) => {
                            self.md_paths.insert(p);
                        }
                        ClassifiedChange::Html(p) => {
                            self.html_changed = true;
                            self.html_paths.insert(p);
                        }
                        ClassifiedChange::DirCreatedOrRenamed(p) => {
                            self.dir_created_or_renamed.insert(p);
                        }
                        ClassifiedChange::DirRemovedOrRenamed(p) => {
                            self.dir_removed_or_renamed.insert(p);
                        }
                    }
                    if self.tracked_len() > MAX_PENDING_PATHS {
                        diag.overflow_rescans.fetch_add(1, Ordering::Relaxed);
                        self.mark_full_rescan(now, debounce, max_wait);
                        break;
                    }
                }
                self.bump_deadline(now, debounce, max_wait);
            }
        }
        diag.record_pending_len(self.tracked_len());
    }

    pub(super) fn take(&mut self, diag: &WatcherDiagnostics) -> PendingBatch {
        let taken = std::mem::take(self);
        self.shrink_if_oversized();
        diag.record_pending_len(0);
        taken
    }

    pub(super) fn clear_all(&mut self, diag: &WatcherDiagnostics) {
        *self = Self::default();
        diag.record_pending_len(0);
    }

    fn shrink_if_oversized(&mut self) {
        if self.md_paths.capacity() > 64 {
            self.md_paths.shrink_to_fit();
        }
        if self.html_paths.capacity() > 64 {
            self.html_paths.shrink_to_fit();
        }
        if self.dir_created_or_renamed.capacity() > 32 {
            self.dir_created_or_renamed.shrink_to_fit();
        }
        if self.dir_removed_or_renamed.capacity() > 32 {
            self.dir_removed_or_renamed.shrink_to_fit();
        }
    }
}

/// What one batch did to the locked-file retry map.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct RetryPlan {
    /// Locked paths that got another retry scheduled by this batch.
    pub(super) scheduled: usize,
    /// Locked paths dropped because they already used `MAX_LOCKED_RETRIES` retries.
    pub(super) gave_up: usize,
}

/// Updates the bounded retry counters after an incremental batch.
///
/// - a path that was attempted and is no longer locked is removed (it synced or vanished);
/// - a path that was not attempted is left alone, so an unrelated batch cannot drop its retry;
/// - a locked path below `MAX_LOCKED_RETRIES` is counted and scheduled again;
/// - a locked path already at the limit is removed (give up).
///
/// When the batch escalated to a full sync (`was_full`) nothing counts as attempted, because a
/// full sync does not report which files were locked.
pub(super) fn update_locked_retries(
    retries: &mut HashMap<String, u8>,
    attempted: &HashSet<String>,
    locked: Vec<String>,
    was_full: bool,
) -> RetryPlan {
    let mut plan = RetryPlan::default();
    if was_full {
        return plan;
    }
    let locked: HashSet<String> = locked.into_iter().collect();
    retries.retain(|path, _| !attempted.contains(path) || locked.contains(path));
    for path in locked {
        let count = retries.entry(path.clone()).or_insert(0);
        if *count < MAX_LOCKED_RETRIES {
            *count += 1;
            plan.scheduled += 1;
        } else {
            retries.remove(&path);
            plan.gave_up += 1;
        }
    }
    plan
}

/// The retry timer after a batch: restarted when a retry was scheduled, cleared when nothing is
/// pending, otherwise the existing deadline is kept (or armed if there was none), so the timer
/// is never armed with an empty map and never idle with a pending retry.
pub(super) fn next_retry_deadline(
    retries_empty: bool,
    current: Option<Instant>,
    scheduled: bool,
    now: Instant,
) -> Option<Instant> {
    let fresh = now + Duration::from_millis(LOCKED_FILE_RETRY_MS);
    if scheduled {
        Some(fresh)
    } else if retries_empty {
        None
    } else {
        current.or(Some(fresh))
    }
}
