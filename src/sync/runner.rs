use std::{
    collections::{HashMap, HashSet},
    fs,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use tokio::{
    sync::{mpsc, Notify},
    time::Instant,
};

use crate::{
    config::VaultProfile,
    models::{CoreEvent, IndexStats},
    storage::Storage,
    vault::fs::{
        content_sha256_hex, scan_vault_html_files, scan_vault_html_subdir,
        scan_vault_markdown_subdir,
    },
};

use super::{
    batch::{next_retry_deadline, update_locked_retries, FsSignal, PendingBatch},
    watcher::{
        drain_pending_native_signals, recv_native_signal, register_native_watcher, sleep_until_opt,
        wait_overflow_notify, NativeWatchBinding,
    },
    SyncCommand, WatcherDiagnostics, WatcherMode, WatcherOptions, MAX_PENDING_PATHS,
};

pub(super) struct WatcherLoop {
    vault: VaultProfile,
    binding: Option<NativeWatchBinding>,
    storage: Storage,
    events_tx: mpsc::UnboundedSender<CoreEvent>,
    cmd_rx: mpsc::UnboundedReceiver<SyncCommand>,
    rescan_flag: Arc<AtomicBool>,
    rescan_notify: Arc<Notify>,
    diag: Arc<WatcherDiagnostics>,
    options: WatcherOptions,
    interval_ms: u64,
    debounce: Duration,
    max_wait: Duration,
    last_poll_fingerprint: Option<String>,
    last_data_version: Option<i64>,
    known_html_paths: HashSet<String>,
    pending: PendingBatch,
    locked_retries: HashMap<String, u8>,
    retry_at: Option<Instant>,
}

struct BatchSyncResult {
    stats: IndexStats,
    locked: Vec<String>,
    dv: Option<i64>,
    should_emit: bool,
    was_full: bool,
    replaced_html: Option<Vec<String>>,
    extra_html: Vec<String>,
}

impl WatcherLoop {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        vault: VaultProfile,
        binding: Option<NativeWatchBinding>,
        storage: Storage,
        events_tx: mpsc::UnboundedSender<CoreEvent>,
        cmd_rx: mpsc::UnboundedReceiver<SyncCommand>,
        rescan_flag: Arc<AtomicBool>,
        rescan_notify: Arc<Notify>,
        diag: Arc<WatcherDiagnostics>,
        options: WatcherOptions,
        interval_ms: u64,
        debounce: Duration,
        max_wait: Duration,
    ) -> Self {
        Self {
            vault,
            binding,
            storage,
            events_tx,
            cmd_rx,
            rescan_flag,
            rescan_notify,
            diag,
            options,
            interval_ms,
            debounce,
            max_wait,
            last_poll_fingerprint: None,
            last_data_version: None,
            known_html_paths: HashSet::new(),
            pending: PendingBatch::default(),
            locked_retries: HashMap::new(),
            retry_at: None,
        }
    }

    pub(super) async fn run(mut self) {
        let mut ticker = tokio::time::interval(Duration::from_millis(self.interval_ms));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Consume the immediate first tick so periodic checks start after one interval.
        ticker.tick().await;

        // 1. Initial reconciliation scan (after watcher registration!)
        if self
            .run_full_sync(true, false, self.binding.is_none())
            .await
        {
            self.diag.initial_scans.fetch_add(1, Ordering::Relaxed);
        }

        // 2. Drain any filesystem events queued while initial sync ran
        drain_pending_native_signals(
            self.binding.as_mut(),
            &mut self.pending,
            self.debounce,
            self.max_wait,
            &self.diag,
        );

        loop {
            let flush_deadline = self.pending.flush_at;
            let retry_deadline = if self.locked_retries.is_empty() {
                None
            } else {
                self.retry_at
            };
            let overflow_notify = self.binding.as_ref().map(|b| b.overflow_notify.clone());

            tokio::select! {
                biased;

                maybe_cmd = self.cmd_rx.recv() => {
                    if !self.handle_command(maybe_cmd).await {
                        break;
                    }
                }

                _ = self.rescan_notify.notified() => {
                    if self.rescan_flag.swap(false, Ordering::AcqRel) {
                        self.diag.rescan_events.fetch_add(1, Ordering::Relaxed);
                        self.pending.mark_full_rescan(Instant::now(), self.debounce, self.max_wait);
                    }
                }

                _ = wait_overflow_notify(overflow_notify.as_deref()), if overflow_notify.is_some() => {
                    if let Some(ref b) = self.binding {
                        if b.overflow_flag.swap(false, Ordering::AcqRel) {
                            self.diag.overflow_rescans.fetch_add(1, Ordering::Relaxed);
                            self.pending.mark_full_rescan(Instant::now(), self.debounce, self.max_wait);
                        }
                    }
                }

                maybe_sig = recv_native_signal(self.binding.as_mut()), if self.binding.is_some() => {
                    self.handle_native_signal(maybe_sig);
                }

                _ = sleep_until_opt(flush_deadline), if flush_deadline.is_some() => {
                    self.handle_flush_deadline().await;
                }

                _ = sleep_until_opt(retry_deadline), if retry_deadline.is_some() => {
                    self.handle_retry_deadline();
                }

                _ = ticker.tick() => {
                    self.handle_tick().await;
                }
            }
        }
        self.storage.set_watched(&self.vault.id, false);
    }

    async fn handle_command(&mut self, maybe_cmd: Option<SyncCommand>) -> bool {
        match maybe_cmd {
            Some(SyncCommand::ReindexNow) => {
                self.pending.clear_all(&self.diag);
                self.locked_retries.clear();
                self.retry_at = None;
                self.run_full_sync(true, true, self.binding.is_none()).await;
                self.diag
                    .post_init_full_scans
                    .fetch_add(1, Ordering::Relaxed);
                true
            }
            Some(SyncCommand::SwitchVault { vault: next }) => {
                self.pending.clear_all(&self.diag);
                self.locked_retries.clear();
                self.retry_at = None;
                self.last_poll_fingerprint = None;
                self.last_data_version = None;
                self.known_html_paths.clear();
                self.storage.set_watched(&self.vault.id, false);
                self.vault = next;

                // Register watcher on the new vault BEFORE initial sync
                self.binding = if self.options.force_polling_fallback {
                    None
                } else {
                    register_native_watcher(&self.vault.path)
                };
                self.diag.set_mode(if self.binding.is_some() {
                    WatcherMode::Native
                } else {
                    WatcherMode::PollingFallback
                });

                if self
                    .run_full_sync(true, false, self.binding.is_none())
                    .await
                {
                    self.diag.initial_scans.fetch_add(1, Ordering::Relaxed);
                }
                drain_pending_native_signals(
                    self.binding.as_mut(),
                    &mut self.pending,
                    self.debounce,
                    self.max_wait,
                    &self.diag,
                );
                true
            }
            None => false,
        }
    }

    fn handle_native_signal(&mut self, maybe_sig: Option<FsSignal>) {
        match maybe_sig {
            Some(sig) => {
                let now = Instant::now();
                self.pending
                    .push_signal(sig, now, self.debounce, self.max_wait, &self.diag);
                drain_pending_native_signals(
                    self.binding.as_mut(),
                    &mut self.pending,
                    self.debounce,
                    self.max_wait,
                    &self.diag,
                );
            }
            None => {
                // Watcher thread terminated unexpectedly; switch cleanly to polling fallback.
                self.binding = None;
                self.diag.set_mode(WatcherMode::PollingFallback);
                self.pending
                    .mark_full_rescan(Instant::now(), self.debounce, self.max_wait);
            }
        }
    }

    async fn handle_flush_deadline(&mut self) {
        drain_pending_native_signals(
            self.binding.as_mut(),
            &mut self.pending,
            self.debounce,
            self.max_wait,
            &self.diag,
        );
        if self.rescan_flag.swap(false, Ordering::AcqRel) {
            self.diag.rescan_events.fetch_add(1, Ordering::Relaxed);
            self.pending.need_full_rescan = true;
        }
        if !self.pending.is_empty() {
            let batch = self.pending.take(&self.diag);
            self.process_batch(batch).await;
        }
    }

    fn handle_retry_deadline(&mut self) {
        self.retry_at = None;
        if !self.locked_retries.is_empty() {
            let paths: Vec<String> = self.locked_retries.keys().cloned().collect();
            let now = Instant::now();
            for p in paths {
                self.pending.md_paths.insert(p);
            }
            self.pending
                .bump_deadline(now, Duration::from_millis(10), Duration::from_millis(20));
        }
    }

    async fn handle_tick(&mut self) {
        if self.binding.is_none() {
            // Fallback polling mode for unsupported volumes.
            self.run_full_sync(false, false, true).await;
            self.diag
                .post_init_full_scans
                .fetch_add(1, Ordering::Relaxed);
        } else {
            // Normal native watch mode: 0 filesystem scans; O(1) PRAGMA data_version check
            // catches DB-only cross-process mutations (e.g. bookmarks).
            self.check_external_db_changes().await;
        }
    }

    async fn process_batch(&mut self, batch: PendingBatch) {
        if batch.need_full_rescan {
            self.run_full_sync(true, false, self.binding.is_none())
                .await;
            self.diag
                .post_init_full_scans
                .fetch_add(1, Ordering::Relaxed);
            // A full sync skips locked files without reporting them, so pending retries stay due.
            self.retry_at = next_retry_deadline(
                self.locked_retries.is_empty(),
                self.retry_at,
                false,
                Instant::now(),
            );
            return;
        }

        let md_paths: Vec<String> = batch.md_paths.into_iter().collect();
        // The paths this batch asks `sync_paths` to look at. A pending retry outside this set was
        // not attempted, so this batch says nothing about whether it is still locked.
        let attempted: HashSet<String> = md_paths.iter().cloned().collect();
        let html_paths: Vec<String> = batch.html_paths.into_iter().collect();
        let dir_created: Vec<String> = batch.dir_created_or_renamed.into_iter().collect();
        let dir_removed: Vec<String> = batch.dir_removed_or_renamed.into_iter().collect();
        let removed_html_in_dir = prune_removed_dir_html(&mut self.known_html_paths, &dir_removed);

        let vault_clone = self.vault.clone();
        let storage_clone = self.storage.clone();
        let prev_dv = self.last_data_version;
        let initial_html_changed = batch.html_changed || removed_html_in_dir;

        let res = tokio::task::spawn_blocking(move || {
            execute_incremental_sync(
                &vault_clone,
                &storage_clone,
                md_paths,
                &dir_created,
                &dir_removed,
                initial_html_changed,
                prev_dv,
            )
        })
        .await;

        match res {
            Ok(Ok(outcome)) => self.apply_batch_outcome(outcome, html_paths, &attempted),
            Ok(Err(err)) => {
                let _ = self.events_tx.send(CoreEvent::SyncStatus {
                    busy: false,
                    summary: format!("Index error: {err}"),
                });
            }
            Err(_) => {}
        }
    }

    fn apply_batch_outcome(
        &mut self,
        outcome: BatchSyncResult,
        html_paths: Vec<String>,
        attempted: &HashSet<String>,
    ) {
        if let Some(v) = outcome.dv {
            self.last_data_version = Some(v);
        }
        if let Some(all_h) = outcome.replaced_html {
            self.known_html_paths = all_h.into_iter().collect();
        } else {
            for hp in html_paths.into_iter().chain(outcome.extra_html) {
                let abs = self
                    .vault
                    .path
                    .join(hp.replace('/', std::path::MAIN_SEPARATOR_STR));
                if abs.is_file() {
                    self.known_html_paths.insert(hp);
                } else {
                    self.known_html_paths.remove(&hp);
                }
            }
        }

        if outcome.was_full {
            self.diag
                .post_init_full_scans
                .fetch_add(1, Ordering::Relaxed);
        } else {
            self.diag
                .incremental_batches
                .fetch_add(1, Ordering::Relaxed);
        }

        // Update bounded retries for transiently locked files.
        let plan = update_locked_retries(
            &mut self.locked_retries,
            attempted,
            outcome.locked,
            outcome.was_full,
        );
        self.diag
            .locked_retries
            .fetch_add(plan.scheduled as u64, Ordering::Relaxed);
        self.retry_at = next_retry_deadline(
            self.locked_retries.is_empty(),
            self.retry_at,
            plan.scheduled > 0,
            Instant::now(),
        );

        if outcome.should_emit {
            let _ = self.events_tx.send(CoreEvent::VaultIndexed {
                stats: outcome.stats,
            });
        }
    }

    async fn check_external_db_changes(&mut self) {
        let vault_clone = self.vault.clone();
        let storage_clone = self.storage.clone();
        let prev_dv = self.last_data_version;

        let res = tokio::task::spawn_blocking(move || {
            let cur_dv = storage_clone.data_version()?;
            if prev_dv == Some(cur_dv) {
                return Ok::<_, anyhow::Error>(None);
            }
            let stats = storage_clone.index_stats(&vault_clone, 0, 0, 0, 0)?;
            Ok(Some((cur_dv, stats)))
        })
        .await;

        if let Ok(Ok(Some((cur_dv, stats)))) = res {
            self.last_data_version = Some(cur_dv);
            self.diag.db_change_reloads.fetch_add(1, Ordering::Relaxed);
            let _ = self.events_tx.send(CoreEvent::VaultIndexed { stats });
        }
    }

    /// Returns whether the scan succeeded; from then on requests rely on this watcher.
    async fn run_full_sync(
        &mut self,
        always_emit: bool,
        force_hash_check: bool,
        compute_poll_fingerprint: bool,
    ) -> bool {
        let vault_clone = self.vault.clone();
        let storage_clone = self.storage.clone();
        let res = tokio::task::spawn_blocking(move || {
            let stats = if force_hash_check {
                storage_clone.reindex_vault(&vault_clone)?
            } else {
                storage_clone.sync_vault(&vault_clone)?
            };
            let dv = storage_clone.data_version().ok();
            let html_files = scan_vault_html_files(&vault_clone.path).unwrap_or_default();
            let html_rel_paths: Vec<String> =
                html_files.iter().map(|h| h.rel_path.clone()).collect();
            let poll_fp = if compute_poll_fingerprint {
                let db_fp = storage_clone
                    .vault_index_fingerprint(&vault_clone.id)
                    .unwrap_or_default();
                let html_fp = html_files_fingerprint_from_list(&html_files);
                Some(format!("{db_fp}|{html_fp}"))
            } else {
                None
            };
            Ok::<_, anyhow::Error>((stats, dv, poll_fp, html_rel_paths))
        })
        .await
        .unwrap_or_else(|join| Err(join.into()));

        match res {
            Ok((stats, dv, poll_fp, html_rel_paths)) => {
                if let Some(v) = dv {
                    self.last_data_version = Some(v);
                }
                self.known_html_paths = html_rel_paths.into_iter().collect();
                let fp_changed = match poll_fp {
                    Some(fp) => {
                        let changed = self.last_poll_fingerprint.as_deref() != Some(fp.as_str());
                        self.last_poll_fingerprint = Some(fp);
                        changed
                    }
                    None => false,
                };
                if always_emit || stats.updated > 0 || stats.removed > 0 || fp_changed {
                    let _ = self.events_tx.send(CoreEvent::VaultIndexed { stats });
                }
                self.storage.set_watched(&self.vault.id, true);
                true
            }
            Err(err) => {
                let _ = self.events_tx.send(CoreEvent::SyncStatus {
                    busy: false,
                    summary: format!("Index error: {err}"),
                });
                false
            }
        }
    }
}

fn prune_removed_dir_html(known_html_paths: &mut HashSet<String>, dir_removed: &[String]) -> bool {
    let mut removed_any = false;
    for prefix in dir_removed {
        let p_norm = prefix.trim_matches('/');
        let p_slash = format!("{p_norm}/");
        let before = known_html_paths.len();
        known_html_paths.retain(|hp| {
            if cfg!(windows) {
                !hp.to_ascii_lowercase()
                    .starts_with(&p_slash.to_ascii_lowercase())
            } else {
                !hp.starts_with(&p_slash)
            }
        });
        if known_html_paths.len() != before {
            removed_any = true;
        }
    }
    removed_any
}

fn execute_incremental_sync(
    vault: &VaultProfile,
    storage: &Storage,
    mut md_paths: Vec<String>,
    dir_created: &[String],
    dir_removed: &[String],
    initial_html_changed: bool,
    prev_dv: Option<i64>,
) -> anyhow::Result<BatchSyncResult> {
    let mut escalated_full_rescan = false;
    let mut extra_html_paths: Vec<String> = Vec::new();
    let mut html_changed = initial_html_changed;

    // Expand newly created / moved-in directories ONLY (never full vault).
    for dir_rel in dir_created {
        let dir_abs = vault
            .path
            .join(dir_rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        if let Ok(meta) = fs::symlink_metadata(&dir_abs) {
            if meta.file_type().is_dir() && !meta.file_type().is_symlink() {
                if let Ok(entries) = scan_vault_markdown_subdir(&vault.path, &dir_abs) {
                    if md_paths.len() + entries.len() > MAX_PENDING_PATHS {
                        escalated_full_rescan = true;
                        break;
                    }
                    for e in entries {
                        md_paths.push(e.rel_path);
                    }
                }
                if let Ok(htmls) = scan_vault_html_subdir(&vault.path, &dir_abs) {
                    if !htmls.is_empty() {
                        html_changed = true;
                        for h in htmls {
                            extra_html_paths.push(h.rel_path);
                        }
                    }
                }
            }
        }
    }

    if escalated_full_rescan {
        let stats = storage.sync_vault(vault)?;
        let dv = storage.data_version().ok();
        let all_html = scan_vault_html_files(&vault.path)
            .unwrap_or_default()
            .into_iter()
            .map(|h| h.rel_path)
            .collect::<Vec<_>>();
        return Ok(BatchSyncResult {
            stats,
            locked: Vec::new(),
            dv,
            should_emit: true,
            was_full: true,
            replaced_html: Some(all_html),
            extra_html: extra_html_paths,
        });
    }

    let outcome = storage.sync_paths(vault, &md_paths, dir_removed)?;
    let dv = storage.data_version().ok();
    let db_changed_externally = dv.is_some() && prev_dv.is_some() && dv != prev_dv;
    let should_emit = outcome.stats.updated > 0
        || outcome.stats.removed > 0
        || html_changed
        || db_changed_externally;

    Ok(BatchSyncResult {
        stats: outcome.stats,
        locked: outcome.locked_paths,
        dv,
        should_emit,
        was_full: false,
        replaced_html: None,
        extra_html: extra_html_paths,
    })
}

fn html_files_fingerprint_from_list(files: &[crate::vault::fs::VaultHtmlFile]) -> String {
    let mut acc = String::new();
    for f in files {
        acc.push_str(&f.rel_path);
        acc.push(':');
        acc.push_str(&f.mtime_ns.to_string());
        acc.push(':');
        acc.push_str(&f.size_bytes.to_string());
        acc.push('|');
    }
    content_sha256_hex(acc.as_bytes())
}
