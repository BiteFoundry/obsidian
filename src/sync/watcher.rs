use std::{
    fs,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use notify::{
    event::{MetadataKind, ModifyKind},
    EventKind, RecommendedWatcher, RecursiveMode, Watcher,
};
use tokio::{
    sync::{mpsc, Notify},
    time::Instant,
};

use crate::vault::fs::{
    has_symlink_component_in_vault, is_html_file_path, is_ignored_dir_name, is_markdown_file_path,
    rel_path_in_vault,
};

use super::{
    batch::{ClassifiedChange, FsSignal, PendingBatch},
    WatcherDiagnostics, EVENT_CHANNEL_CAPACITY,
};

pub(super) struct NativeWatchBinding {
    _watcher: RecommendedWatcher,
    pub(super) rx: mpsc::Receiver<FsSignal>,
    pub(super) overflow_flag: Arc<AtomicBool>,
    pub(super) overflow_notify: Arc<Notify>,
}

pub(super) async fn wait_overflow_notify(notify: Option<&Notify>) {
    match notify {
        Some(n) => n.notified().await,
        None => std::future::pending::<()>().await,
    }
}

pub(super) async fn recv_native_signal(
    binding: Option<&mut NativeWatchBinding>,
) -> Option<FsSignal> {
    match binding {
        Some(b) => b.rx.recv().await,
        None => std::future::pending::<Option<FsSignal>>().await,
    }
}

pub(super) async fn sleep_until_opt(deadline: Option<Instant>) {
    match deadline {
        Some(t) => tokio::time::sleep_until(t).await,
        None => std::future::pending::<()>().await,
    }
}

pub(super) fn drain_pending_native_signals(
    binding: Option<&mut NativeWatchBinding>,
    pending: &mut PendingBatch,
    debounce: Duration,
    max_wait: Duration,
    diag: &WatcherDiagnostics,
) {
    let Some(b) = binding else {
        return;
    };
    let now = Instant::now();
    while let Ok(sig) = b.rx.try_recv() {
        pending.push_signal(sig, now, debounce, max_wait, diag);
    }
    if b.overflow_flag.swap(false, Ordering::AcqRel) {
        diag.overflow_rescans.fetch_add(1, Ordering::Relaxed);
        pending.mark_full_rescan(now, debounce, max_wait);
    }
}

pub(super) fn watcher_config() -> notify::Config {
    notify::Config::default().with_follow_symlinks(false)
}

pub(super) fn register_native_watcher(vault_root: &Path) -> Option<NativeWatchBinding> {
    if !vault_root.is_dir() {
        return None;
    }
    let root_owned = vault_root.to_path_buf();
    let canonical_root = fs::canonicalize(vault_root).ok();
    let watch_root = canonical_root
        .as_deref()
        .unwrap_or(vault_root)
        .to_path_buf();
    let (tx, rx) = mpsc::channel::<FsSignal>(EVENT_CHANNEL_CAPACITY);
    let overflow_flag = Arc::new(AtomicBool::new(false));
    let overflow_notify = Arc::new(Notify::new());

    let overflow_cb = overflow_flag.clone();
    let notify_cb = overflow_notify.clone();
    let mut watcher = RecommendedWatcher::new(
        move |res: notify::Result<notify::Event>| match res {
            Ok(ev) => {
                if ev.need_rescan() {
                    if tx.try_send(FsSignal::Rescan).is_err() {
                        overflow_cb.store(true, Ordering::Release);
                        notify_cb.notify_one();
                    }
                    return;
                }
                let changes = classify_notify_event(&root_owned, canonical_root.as_deref(), &ev);
                if changes.is_empty() {
                    return;
                }
                if tx.try_send(FsSignal::Batch(changes)).is_err() {
                    overflow_cb.store(true, Ordering::Release);
                    notify_cb.notify_one();
                }
            }
            Err(_) => {
                if tx.try_send(FsSignal::Rescan).is_err() {
                    overflow_cb.store(true, Ordering::Release);
                    notify_cb.notify_one();
                }
            }
        },
        watcher_config(),
    )
    .ok()?;

    if watcher
        .watch(&watch_root, RecursiveMode::Recursive)
        .is_err()
    {
        return None;
    }

    Some(NativeWatchBinding {
        _watcher: watcher,
        rx,
        overflow_flag,
        overflow_notify,
    })
}

fn is_non_mutating_event(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::Access(_)
            | EventKind::Modify(ModifyKind::Metadata(
                MetadataKind::AccessTime | MetadataKind::Ownership | MetadataKind::Permissions
            ))
    )
}

fn is_temp_or_hidden_filename(rel_path: &str) -> bool {
    let fname = rel_path.rsplit('/').next().unwrap_or(rel_path);
    if fname.starts_with('.') {
        return true;
    }
    let lower = fname.to_ascii_lowercase();
    lower.ends_with(".tmp")
        || lower.ends_with(".bak")
        || lower.ends_with(".swp")
        || lower.ends_with(".swo")
        || lower.ends_with(".part")
        || lower.ends_with(".crdownload")
        || lower.ends_with('~')
}

fn classify_notify_event(
    vault_root: &Path,
    canonical_root: Option<&Path>,
    ev: &notify::Event,
) -> Vec<ClassifiedChange> {
    if is_non_mutating_event(&ev.kind) {
        return Vec::new();
    }
    let is_create_or_rename = matches!(
        ev.kind,
        EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(_)) | EventKind::Any
    );
    let is_remove_or_rename = matches!(
        ev.kind,
        EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_)) | EventKind::Any
    );

    let mut out = Vec::new();
    for path in &ev.paths {
        let Some(rel) = rel_path_in_vault(vault_root, canonical_root, path) else {
            continue;
        };
        if has_symlink_component_in_vault(vault_root, &rel) {
            continue;
        }
        if is_markdown_file_path(&rel) {
            out.push(ClassifiedChange::Md(rel));
            continue;
        }
        if is_html_file_path(&rel) {
            out.push(ClassifiedChange::Html(rel));
            continue;
        }

        // Ignore hidden/system directory names themselves (e.g., `.obsidian` created/modified).
        let last_seg = rel.rsplit('/').next().unwrap_or(&rel);
        if is_ignored_dir_name(last_seg) {
            continue;
        }

        // Handle directory create / move / rename / remove events cleanly without triggering
        // scans on unrelated temp or non-note files.
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                if meta.file_type().is_dir()
                    && !meta.file_type().is_symlink()
                    && is_create_or_rename
                {
                    out.push(ClassifiedChange::DirCreatedOrRenamed(rel));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if is_remove_or_rename && !is_temp_or_hidden_filename(&rel) {
                    out.push(ClassifiedChange::DirRemovedOrRenamed(rel));
                }
            }
            Err(_) => {}
        }
    }
    out
}
