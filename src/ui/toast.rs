//! Transient toast notification queue and leak-protected background task board,
//! backed by [`bitefoundry_tui_chrome::toast`].

use std::time::Instant;

pub use bitefoundry_tui_chrome::toast::{
    TaskBoard, TaskEntry as TaskStatus, TaskState, Toast, ToastLevel, ToastLevel as ToastKind,
    DEFAULT_TOAST_TTL, STALE_TASK_AFTER,
};

#[derive(Debug, Default, Clone)]
pub struct ToastQueue {
    inner: bitefoundry_tui_chrome::toast::ToastQueue,
}

impl ToastQueue {
    pub fn new() -> Self {
        Self {
            inner: bitefoundry_tui_chrome::toast::ToastQueue::new(),
        }
    }

    pub fn push(&mut self, toast: Toast) {
        self.inner.push(toast);
    }

    pub fn info(&mut self, message: impl Into<String>) {
        self.inner.info(message);
    }

    pub fn success(&mut self, message: impl Into<String>) {
        self.inner.success(message);
    }

    pub fn warning(&mut self, message: impl Into<String>) {
        self.inner.warn(message);
    }

    pub fn error(&mut self, message: impl Into<String>) {
        self.inner.error(message);
    }

    pub fn current(&self) -> Option<&Toast> {
        self.inner.current()
    }

    pub fn latest(&self) -> Option<&Toast> {
        self.inner.current()
    }

    pub fn len(&self) -> usize {
        self.inner.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    pub fn tick(&mut self, now: Instant) -> bool {
        self.inner.tick(now)
    }

    pub fn next_expiry(&self) -> Option<Instant> {
        self.inner.next_expiry()
    }

    /// Returns whether pruning removed the toast shown in the status bar.
    pub fn prune(&mut self) -> bool {
        let had_toast = !self.inner.is_empty();
        self.inner.tick(Instant::now());
        had_toast && self.inner.is_empty()
    }

    pub fn clear(&mut self) {
        self.inner.clear();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn toast_queue_delegates_dedup_expiry_and_pruning() {
        let mut queue = ToastQueue::new();
        let t0 = Instant::now();
        queue.push(Toast {
            message: "Old toast".to_string(),
            level: ToastKind::Info,
            created_at: t0,
            ttl: Duration::ZERO,
        });
        assert!(queue.prune());
        assert!(!queue.prune());

        queue.push(Toast {
            message: "Sync failed".to_string(),
            level: ToastKind::Error,
            created_at: t0,
            ttl: Duration::from_secs(4),
        });
        queue.error("Sync failed");
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.latest().unwrap().level, ToastKind::Error);
    }

    #[test]
    fn task_board_enforces_120s_stale_guard() {
        assert_eq!(STALE_TASK_AFTER, Duration::from_secs(120));
        let mut board = TaskBoard::new();
        let t0 = Instant::now();
        board.start_at("history", "history", t0);
        assert_eq!(board.first_running_at(t0).unwrap().label, "history");
        assert!(board.first_running_at(t0 + STALE_TASK_AFTER).is_none());
        board.finish("history");
        assert_eq!(board.last().unwrap().state, TaskState::Done);
    }
}
