//! Incremental background vault watcher & re-indexer.
//!
//! Uses `notify::recommended_watcher` (ReadDirectoryChangesW / FSEvents / inotify) to
//! react immediately to local Markdown, HTML, and directory mutations with short bounded
//! debouncing and path-scoped SQLite indexing, while keeping 0 repeated full vault scans
//! while idle. Falls back automatically to `watch_poll_ms` polling on unsupported volumes
//! and performs a single full reconciliation on watcher overflow/rescan notifications.

mod batch;
mod runner;
#[cfg(test)]
mod tests;
mod watcher;

use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering},
        Arc,
    },
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, watch, Notify};

use crate::{config::VaultProfile, models::CoreEvent, storage::Storage};

use runner::WatcherLoop;
use watcher::register_native_watcher;

const EVENT_CHANNEL_CAPACITY: usize = 1024;
const MAX_PENDING_PATHS: usize = 256;
const DEFAULT_DEBOUNCE_MS: u64 = 55;
const DEFAULT_MAX_COALESCE_MS: u64 = 180;
const LOCKED_FILE_RETRY_MS: u64 = 120;
const MAX_LOCKED_RETRIES: u8 = 3;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FocusTarget {
    pub active_note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SyncCommand {
    ReindexNow,
    SwitchVault { vault: VaultProfile },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatcherMode {
    Native,
    PollingFallback,
}

impl WatcherMode {
    fn as_u8(self) -> u8 {
        match self {
            Self::Native => 1,
            Self::PollingFallback => 2,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Native,
            _ => Self::PollingFallback,
        }
    }
}

/// Live atomic diagnostics for the background vault watcher (used in tests and benchmarks).
#[derive(Debug, Default)]
pub struct WatcherDiagnostics {
    mode: AtomicU8,
    pub initial_scans: AtomicU64,
    pub post_init_full_scans: AtomicU64,
    pub incremental_batches: AtomicU64,
    pub rescan_events: AtomicU64,
    pub overflow_rescans: AtomicU64,
    pub db_change_reloads: AtomicU64,
    pub locked_retries: AtomicU64,
    pub pending_queue_len: AtomicU64,
    pub pending_queue_high_water: AtomicU64,
}

impl WatcherDiagnostics {
    pub fn mode(&self) -> WatcherMode {
        WatcherMode::from_u8(self.mode.load(Ordering::Acquire))
    }

    fn set_mode(&self, mode: WatcherMode) {
        self.mode.store(mode.as_u8(), Ordering::Release);
    }

    fn record_pending_len(&self, len: usize) {
        let v = len as u64;
        self.pending_queue_len.store(v, Ordering::Release);
        let mut prev = self.pending_queue_high_water.load(Ordering::Relaxed);
        while v > prev {
            match self.pending_queue_high_water.compare_exchange_weak(
                prev,
                v,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(cur) => prev = cur,
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct WatcherOptions {
    pub force_polling_fallback: bool,
    pub debounce_ms: u64,
    pub max_coalesce_ms: u64,
}

impl Default for WatcherOptions {
    fn default() -> Self {
        Self {
            force_polling_fallback: false,
            debounce_ms: DEFAULT_DEBOUNCE_MS,
            max_coalesce_ms: DEFAULT_MAX_COALESCE_MS,
        }
    }
}

#[derive(Clone)]
pub struct SyncController {
    _focus_tx: watch::Sender<FocusTarget>,
    cmd_tx: mpsc::UnboundedSender<SyncCommand>,
    rescan_flag: Arc<AtomicBool>,
    rescan_notify: Arc<Notify>,
    has_live_worker: bool,
}

impl SyncController {
    pub fn from_channels(
        focus_tx: watch::Sender<FocusTarget>,
        cmd_tx: mpsc::UnboundedSender<SyncCommand>,
    ) -> Self {
        Self {
            _focus_tx: focus_tx,
            cmd_tx,
            rescan_flag: Arc::new(AtomicBool::new(false)),
            rescan_notify: Arc::new(Notify::new()),
            has_live_worker: false,
        }
    }

    pub fn reindex_now(&self) {
        let _ = self.cmd_tx.send(SyncCommand::ReindexNow);
    }

    /// Queues an asynchronous full reindex when backed by a live background watcher task.
    /// Returns `false` for disconnected/mock controllers created via `from_channels`.
    pub fn try_reindex_now(&self) -> bool {
        self.has_live_worker && self.cmd_tx.send(SyncCommand::ReindexNow).is_ok()
    }

    /// Queues an asynchronous vault switch when backed by a live background watcher task.
    /// Returns `false` for disconnected/mock controllers created via `from_channels`.
    pub fn try_switch_vault(&self, vault: VaultProfile) -> bool {
        self.has_live_worker && self.cmd_tx.send(SyncCommand::SwitchVault { vault }).is_ok()
    }

    /// Signals that filesystem events may have been dropped, triggering a single full reconciliation.
    pub fn request_rescan(&self) {
        self.rescan_flag.store(true, Ordering::Release);
        self.rescan_notify.notify_one();
    }
}

/// Starts the watcher a long-running server (stdio MCP, HTTP) keeps on its launch vault and
/// waits for the first index, so requests start against the whole vault and never rescan it.
/// Index errors, including a failed first index, are reported on stderr; until a first index
/// succeeds, requests fall back to rescanning the vault at most once per second.
pub async fn start_server_watcher(
    vault: VaultProfile,
    storage: Storage,
    poll_ms: u64,
) -> SyncController {
    fn report(event: CoreEvent) {
        if let CoreEvent::SyncStatus { summary, .. } = event {
            eprintln!("obsidian: {summary}");
        }
    }
    let (events_tx, mut events) = mpsc::unbounded_channel();
    let ctrl = spawn_vault_watcher(vault, storage, poll_ms, events_tx);
    if let Some(first) = events.recv().await {
        report(first);
    }
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            report(event);
        }
    });
    ctrl
}

/// Spawns an event-driven filesystem watcher for `initial_vault`, falling back to
/// `poll_ms` polling only when the OS watcher cannot monitor the vault volume.
pub fn spawn_vault_watcher(
    initial_vault: VaultProfile,
    storage: Storage,
    poll_ms: u64,
    events_tx: mpsc::UnboundedSender<CoreEvent>,
) -> SyncController {
    let (ctrl, _diag) = spawn_vault_watcher_with_options(
        initial_vault,
        storage,
        poll_ms,
        events_tx,
        WatcherOptions::default(),
    );
    ctrl
}

/// Spawns the vault watcher with explicit options and returns live diagnostics counters.
pub fn spawn_vault_watcher_with_options(
    initial_vault: VaultProfile,
    storage: Storage,
    poll_ms: u64,
    events_tx: mpsc::UnboundedSender<CoreEvent>,
    options: WatcherOptions,
) -> (SyncController, Arc<WatcherDiagnostics>) {
    let (focus_tx, _focus_rx) = watch::channel(FocusTarget::default());
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel::<SyncCommand>();
    let diag = Arc::new(WatcherDiagnostics::default());
    let rescan_flag = Arc::new(AtomicBool::new(false));
    let rescan_notify = Arc::new(Notify::new());

    let interval_ms = poll_ms.clamp(500, 60_000);
    let debounce = Duration::from_millis(options.debounce_ms.max(10));
    let max_wait = Duration::from_millis(options.max_coalesce_ms.max(options.debounce_ms.max(20)));

    // Register native OS watcher synchronously BEFORE the initial sync so no mutations
    // during startup are missed.
    let initial_binding = if options.force_polling_fallback {
        None
    } else {
        register_native_watcher(&initial_vault.path)
    };
    diag.set_mode(if initial_binding.is_some() {
        WatcherMode::Native
    } else {
        WatcherMode::PollingFallback
    });

    let worker = WatcherLoop::new(
        initial_vault,
        initial_binding,
        storage,
        events_tx,
        cmd_rx,
        rescan_flag.clone(),
        rescan_notify.clone(),
        diag.clone(),
        options,
        interval_ms,
        debounce,
        max_wait,
    );
    tokio::spawn(worker.run());

    (
        SyncController {
            _focus_tx: focus_tx,
            cmd_tx,
            rescan_flag,
            rescan_notify,
            has_live_worker: true,
        },
        diag,
    )
}
