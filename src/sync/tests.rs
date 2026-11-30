use std::{
    collections::{HashMap, HashSet},
    fs,
    sync::atomic::Ordering,
    time::Duration,
};

use tokio::{sync::mpsc, time::Instant};

use crate::{config::write_atomic, models::CoreEvent, storage::Storage, vault::vault_from_dir};

use super::{
    batch::{next_retry_deadline, update_locked_retries, RetryPlan},
    spawn_vault_watcher_with_options,
    watcher::watcher_config,
    WatcherMode, WatcherOptions, LOCKED_FILE_RETRY_MS, MAX_LOCKED_RETRIES, MAX_PENDING_PATHS,
};

fn obs06_set(paths: &[&str]) -> HashSet<String> {
    paths.iter().map(|p| p.to_string()).collect()
}

fn obs06_locked(paths: &[&str]) -> Vec<String> {
    paths.iter().map(|p| p.to_string()).collect()
}

#[test]
fn obs06_unrelated_success_keeps_pending_retry() {
    let now = Instant::now();
    let deadline = Some(now + Duration::from_millis(40));
    let mut retries = HashMap::from([("A.md".to_string(), 1u8)]);

    let plan = update_locked_retries(&mut retries, &obs06_set(&["B.md"]), Vec::new(), false);

    assert_eq!(plan, RetryPlan::default());
    assert_eq!(retries, HashMap::from([("A.md".to_string(), 1u8)]));
    // The existing deadline is kept, not pushed back and not cleared.
    assert_eq!(
        next_retry_deadline(retries.is_empty(), deadline, false, now),
        deadline
    );
    // With no deadline left (the timer already fired) one is armed again.
    assert_eq!(
        next_retry_deadline(retries.is_empty(), None, false, now),
        Some(now + Duration::from_millis(LOCKED_FILE_RETRY_MS))
    );
}

#[test]
fn obs06_attempted_success_clears_retry() {
    let now = Instant::now();
    let mut retries = HashMap::from([("A.md".to_string(), 1u8)]);

    let plan = update_locked_retries(&mut retries, &obs06_set(&["A.md"]), Vec::new(), false);

    assert_eq!(plan, RetryPlan::default());
    assert!(retries.is_empty());
    let deadline = Some(now + Duration::from_millis(40));
    assert_eq!(
        next_retry_deadline(retries.is_empty(), deadline, false, now),
        None
    );
}

#[test]
fn obs06_retry_gives_up_at_max() {
    let now = Instant::now();
    let mut retries: HashMap<String, u8> = HashMap::new();
    let attempted = obs06_set(&["A.md"]);
    let mut deadline = None;

    for attempt in 1..=MAX_LOCKED_RETRIES {
        let plan = update_locked_retries(&mut retries, &attempted, obs06_locked(&["A.md"]), false);
        assert_eq!(
            plan,
            RetryPlan {
                scheduled: 1,
                gave_up: 0
            }
        );
        assert_eq!(retries.get("A.md"), Some(&attempt));
        deadline = next_retry_deadline(retries.is_empty(), deadline, true, now);
        assert!(deadline.is_some());
    }

    // Locked once more after MAX_LOCKED_RETRIES retries: give up.
    let plan = update_locked_retries(&mut retries, &attempted, obs06_locked(&["A.md"]), false);
    assert_eq!(
        plan,
        RetryPlan {
            scheduled: 0,
            gave_up: 1
        }
    );
    assert!(retries.is_empty());
    assert_eq!(
        next_retry_deadline(retries.is_empty(), deadline, plan.scheduled > 0, now),
        None
    );
}

#[test]
fn obs06_full_sync_does_not_drop_pending() {
    let now = Instant::now();
    let deadline = Some(now + Duration::from_millis(40));
    let mut retries = HashMap::from([("A.md".to_string(), 1u8)]);

    let plan = update_locked_retries(&mut retries, &obs06_set(&["A.md"]), Vec::new(), true);

    assert_eq!(plan, RetryPlan::default());
    assert_eq!(retries, HashMap::from([("A.md".to_string(), 1u8)]));
    assert_eq!(
        next_retry_deadline(retries.is_empty(), deadline, false, now),
        deadline
    );
}

#[test]
fn obs06_mixed_batch_tracks_each_path_separately() {
    let mut retries = HashMap::from([
        ("A.md".to_string(), 1u8),
        ("Gone.md".to_string(), 2u8),
        ("Limit.md".to_string(), MAX_LOCKED_RETRIES),
    ]);
    // A is pending and untouched; Gone and Limit are retried; B is newly locked.
    let attempted = obs06_set(&["Gone.md", "Limit.md", "B.md"]);

    let plan = update_locked_retries(
        &mut retries,
        &attempted,
        obs06_locked(&["Limit.md", "B.md"]),
        false,
    );

    assert_eq!(
        plan,
        RetryPlan {
            scheduled: 1,
            gave_up: 1
        }
    );
    assert_eq!(
        retries,
        HashMap::from([("A.md".to_string(), 1u8), ("B.md".to_string(), 1u8)])
    );
}

#[tokio::test]
async fn test_native_watcher_incremental_save_atomic_rename_dir_and_zero_idle_rescans() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("WatchVault");
    fs::create_dir_all(root.join("FolderA")).unwrap();
    fs::write(root.join("Alpha.md"), "# Alpha\n\nInitial alpha.\n").unwrap();
    fs::write(
        root.join("FolderA/Nested.md"),
        "# Nested\n\nLinks to [[Alpha]].\n",
    )
    .unwrap();

    let db_file = tmp.path().join("index.db");
    let vault = vault_from_dir(&root, Some("WatchVault"));
    let storage = Storage::open(&db_file).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();

    let (ctrl, diag) = spawn_vault_watcher_with_options(
        vault.clone(),
        storage.clone(),
        500,
        tx,
        WatcherOptions::default(),
    );
    assert_eq!(diag.mode(), WatcherMode::Native);

    // Initial startup event
    let ev0 = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(ev0, CoreEvent::VaultIndexed { .. }));
    assert_eq!(diag.post_init_full_scans.load(Ordering::Acquire), 0);

    // 1. Atomic replace on Alpha.md -> incremental update, 0 full scans
    write_atomic(&root.join("Alpha.md"), b"# Alpha\n\nATOMIC_TOKEN_101\n").unwrap();
    let ev1 = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(ev1, CoreEvent::VaultIndexed { .. }));
    assert_eq!(diag.post_init_full_scans.load(Ordering::Acquire), 0);
    assert!(diag.incremental_batches.load(Ordering::Acquire) >= 1);
    let hits = storage
        .search_notes(&vault.id, "ATOMIC_TOKEN_101", 10)
        .unwrap();
    assert_eq!(hits.len(), 1);

    // 2. Directory rename FolderA -> FolderB removes old FolderA/Nested.md and indexes FolderB/Nested.md
    fs::rename(root.join("FolderA"), root.join("FolderB")).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        let ev = tokio::time::timeout(rem, rx.recv()).await.unwrap().unwrap();
        if matches!(ev, CoreEvent::VaultIndexed { .. }) {
            let notes = storage.list_notes(&vault.id, None).unwrap();
            if notes.iter().any(|n| n.rel_path == "FolderB/Nested.md")
                && !notes.iter().any(|n| n.rel_path == "FolderA/Nested.md")
            {
                break;
            }
        }
    }
    let bl = storage.get_backlinks(&vault.id, "Alpha.md").unwrap();
    assert_eq!(bl.len(), 1);
    assert_eq!(bl[0].source_path, "FolderB/Nested.md");

    // 3. Idle for 1.2s (> 2x watch_poll_ms=500ms) -> 0 full scans and 0 spurious events
    let full_before = diag.post_init_full_scans.load(Ordering::Acquire);
    let spurious = tokio::time::timeout(Duration::from_millis(1200), rx.recv()).await;
    assert!(
        spurious.is_err(),
        "idle vault must not emit spurious events"
    );
    assert_eq!(
        diag.post_init_full_scans.load(Ordering::Acquire),
        full_before,
        "idle native watcher must run 0 repeated full scans"
    );

    // 4. DB-only bookmark toggle from another connection -> detected via PRAGMA data_version
    let storage_other = Storage::open(&db_file).unwrap();
    assert!(storage_other
        .toggle_bookmark(&vault.id, "Alpha.md")
        .unwrap());
    let ev_bm = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(ev_bm, CoreEvent::VaultIndexed { .. }));
    assert!(diag.db_change_reloads.load(Ordering::Acquire) >= 1);
    assert!(
        storage
            .get_note_summary(&vault.id, "Alpha.md")
            .unwrap()
            .unwrap()
            .is_bookmarked
    );

    // 5. Explicit rescan notification triggers exactly one full reconciliation
    let full_before_rescan = diag.post_init_full_scans.load(Ordering::Acquire);
    ctrl.request_rescan();
    let ev_rescan = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(ev_rescan, CoreEvent::VaultIndexed { .. }));
    assert_eq!(
        diag.post_init_full_scans.load(Ordering::Acquire),
        full_before_rescan + 1
    );
}

#[tokio::test]
async fn test_polling_fallback_mode_and_burst_bounded_queue() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("FallbackVault");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("Seed.md"), "# Seed\n\nInitial.\n").unwrap();

    let vault = vault_from_dir(&root, Some("FallbackVault"));
    let storage = Storage::open_in_memory().unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();

    let (_ctrl, diag) = spawn_vault_watcher_with_options(
        vault.clone(),
        storage.clone(),
        500,
        tx,
        WatcherOptions {
            force_polling_fallback: true,
            ..Default::default()
        },
    );
    assert_eq!(diag.mode(), WatcherMode::PollingFallback);
    let _ = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .unwrap()
        .unwrap();

    fs::write(root.join("Seed.md"), "# Seed\n\nFALLBACK_POLL_TOKEN_909\n").unwrap();
    let ev = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(ev, CoreEvent::VaultIndexed { .. }));
    assert_eq!(
        storage
            .search_notes(&vault.id, "FALLBACK_POLL_TOKEN_909", 10)
            .unwrap()
            .len(),
        1
    );
    assert!(diag.post_init_full_scans.load(Ordering::Acquire) >= 1);
}

#[tokio::test]
async fn test_burst_copy_stays_bounded_and_drains_queue() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("BurstVault");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("Anchor.md"), "# Anchor\n\nStart.\n").unwrap();

    let vault = vault_from_dir(&root, Some("BurstVault"));
    let storage = Storage::open_in_memory().unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();

    let (_ctrl, diag) = spawn_vault_watcher_with_options(
        vault.clone(),
        storage.clone(),
        2_500,
        tx,
        WatcherOptions::default(),
    );
    assert_eq!(diag.mode(), WatcherMode::Native);
    let _ = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .unwrap()
        .unwrap();

    // Burst-create 320 notes (> MAX_PENDING_PATHS = 256)
    for i in 0..320 {
        fs::write(
            root.join(format!("Burst_{i:04}.md")),
            format!("# Burst {i}\n\nBURST_NOTE_{i:04}\n"),
        )
        .unwrap();
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        let _ = tokio::time::timeout(rem, rx.recv()).await.unwrap().unwrap();
        if storage.note_count(&vault.id).unwrap() == 321 {
            break;
        }
    }
    assert_eq!(diag.pending_queue_len.load(Ordering::Acquire), 0);
    assert!(
        diag.pending_queue_high_water.load(Ordering::Acquire) <= (MAX_PENDING_PATHS + 1) as u64,
        "pending queue high water must remain bounded"
    );
}

#[test]
fn test_watcher_config_disables_follow_symlinks() {
    assert!(
        !watcher_config().follow_symlinks(),
        "native watcher config must disable follow_symlinks to match vault traversal"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_native_watcher_skips_symlink_directory() {
    use crate::vault::fs::scan_vault_markdown_subdir;
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("SymlinkVault");
    let outside = tmp.path().join("OutsideTarget");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(root.join("Real.md"), "# Real\n\nREAL_INIT\n").unwrap();
    fs::write(outside.join("External.md"), "# External\n\nOUTSIDE_INIT\n").unwrap();
    symlink(&outside, root.join("LinkedDir")).unwrap();

    let vault = vault_from_dir(&root, Some("SymlinkVault"));
    let storage = Storage::open_in_memory().unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();

    let (_ctrl, diag) = spawn_vault_watcher_with_options(
        vault.clone(),
        storage.clone(),
        2_500,
        tx,
        WatcherOptions::default(),
    );
    assert_eq!(diag.mode(), WatcherMode::Native);

    let _ = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(storage.note_count(&vault.id).unwrap(), 1);
    assert!(scan_vault_markdown_subdir(&root, &root.join("LinkedDir"))
        .unwrap()
        .is_empty());

    // Mutate file inside the symlinked external directory: watcher must ignore it.
    fs::write(
        outside.join("External.md"),
        "# External\n\nOUTSIDE_MUTATED_999\n",
    )
    .unwrap();
    let ignored = tokio::time::timeout(Duration::from_millis(400), rx.recv()).await;
    assert!(
        ignored.is_err(),
        "mutations inside symlinked directory must not emit watcher events"
    );
    assert_eq!(storage.note_count(&vault.id).unwrap(), 1);
    assert!(storage
        .search_notes(&vault.id, "OUTSIDE_MUTATED_999", 10)
        .unwrap()
        .is_empty());

    // Real vault file mutations still propagate normally.
    fs::write(root.join("Real.md"), "# Real\n\nREAL_UPDATED_123\n").unwrap();
    let ev = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(ev, CoreEvent::VaultIndexed { .. }));
    assert_eq!(
        storage
            .search_notes(&vault.id, "REAL_UPDATED_123", 10)
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn test_symlinked_home_vault_scan_and_watcher_work_while_inner_symlinks_blocked() {
    let tmp = tempfile::tempdir().unwrap();
    let real_home = tmp.path().join("real_home");
    let linked_home = tmp.path().join("linked_home");
    let real_vault = real_home.join("Vault");
    let outside = tmp.path().join("OutsideSecret");
    fs::create_dir_all(&real_vault).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(real_vault.join("HomeNote.md"), "# HomeNote\n\nINIT_HOME\n").unwrap();
    fs::write(
        outside.join("External.md"),
        "# External\n\nOUTSIDE_SECRET_INIT\n",
    )
    .unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(&real_home, &linked_home).unwrap();
        symlink(&outside, real_vault.join("InnerLink")).unwrap();
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::symlink_dir;
        let is_unprivileged = |err: &std::io::Error| {
            err.kind() == std::io::ErrorKind::PermissionDenied || err.raw_os_error() == Some(1314)
        };
        if let Err(err) = symlink_dir(&real_home, &linked_home) {
            if is_unprivileged(&err) {
                return;
            }
            panic!("failed to create symlink_dir for home: {err}");
        }
        if let Err(err) = symlink_dir(&outside, real_vault.join("InnerLink")) {
            if is_unprivileged(&err) {
                return;
            }
            panic!("failed to create symlink_dir inside vault: {err}");
        }
    }

    let linked_vault = linked_home.join("Vault");
    let scanned = crate::vault::fs::scan_vault_markdown_files(&linked_vault).unwrap();
    assert_eq!(scanned.len(), 1);
    assert_eq!(scanned[0].rel_path, "HomeNote.md");

    let mut vault = vault_from_dir(&linked_vault, Some("LinkedHomeVault"));
    // Keep the uncanonicalized symlinked-HOME path in VaultProfile, matching config.toml/obsidian.json.
    vault.path = linked_vault.clone();

    let storage = Storage::open_in_memory().unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();

    let (_ctrl, diag) = spawn_vault_watcher_with_options(
        vault.clone(),
        storage.clone(),
        2_500,
        tx,
        WatcherOptions::default(),
    );
    assert_eq!(diag.mode(), WatcherMode::Native);

    let _ = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(storage.note_count(&vault.id).unwrap(), 1);

    // Mutations inside the inner symlinked directory must still be ignored.
    fs::write(
        outside.join("External.md"),
        "# External\n\nOUTSIDE_MUTATED_SYMLINK_HOME\n",
    )
    .unwrap();
    let ignored = tokio::time::timeout(Duration::from_millis(400), rx.recv()).await;
    assert!(
        ignored.is_err(),
        "mutations inside inner symlinked directory must be ignored"
    );
    assert_eq!(storage.note_count(&vault.id).unwrap(), 1);
    assert!(storage
        .search_notes(&vault.id, "OUTSIDE_MUTATED_SYMLINK_HOME", 10)
        .unwrap()
        .is_empty());

    // Mutations to real notes under the symlinked $HOME vault must propagate cleanly.
    fs::write(
        linked_vault.join("HomeNote.md"),
        "# HomeNote\n\nSYMLINK_HOME_UPDATED_777\n",
    )
    .unwrap();
    let ev = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(ev, CoreEvent::VaultIndexed { .. }));
    assert_eq!(
        storage
            .search_notes(&vault.id, "SYMLINK_HOME_UPDATED_777", 10)
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn test_native_watcher_suppresses_same_connection_self_write_echo_but_emits_cross_process_write(
) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("EchoVault");
    fs::create_dir_all(&root).unwrap();
    let note_abs = root.join("Note.md");
    fs::write(&note_abs, "# Note\n\nInitial.\n").unwrap();

    let db_file = tmp.path().join("echo.db");
    let vault = vault_from_dir(&root, Some("EchoVault"));
    let storage_tui = Storage::open(&db_file).unwrap();
    let storage_cli = Storage::open(&db_file).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();

    let (_ctrl, diag) = spawn_vault_watcher_with_options(
        vault.clone(),
        storage_tui.clone(),
        2_500,
        tx,
        WatcherOptions::default(),
    );
    assert_eq!(diag.mode(), WatcherMode::Native);

    // Consume initial startup VaultIndexed
    let init_ev = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(init_ev, CoreEvent::VaultIndexed { .. }));

    // 1. Same-connection write + upsert_single_note (like TUI inline autosave):
    //    watcher sees OS modify event, runs sync_paths (updated == 0, same data_version),
    //    and MUST suppress the redundant echo VaultIndexed event!
    let self_body = "# Note\n\nSELF_INLINE_SAVE_42\n";
    write_atomic(&note_abs, self_body.as_bytes()).unwrap();
    let (mt_ms, sz) = crate::vault::fs::file_mtime_and_size(&note_abs);
    storage_tui
        .upsert_single_note(&vault, "Note.md", self_body, mt_ms, sz)
        .unwrap();

    let echo = tokio::time::timeout(Duration::from_millis(450), rx.recv()).await;
    assert!(
        echo.is_err(),
        "same-connection self-write must not emit a redundant echo VaultIndexed reload"
    );

    // 2. Cross-connection write + sync (like CLI/HTTP/MCP stealing the delta):
    //    PRAGMA data_version increments on storage_tui, so watcher MUST still emit VaultIndexed!
    write_atomic(&note_abs, b"# Note\n\nCROSS_PROCESS_WRITE_99\n").unwrap();
    storage_cli
        .sync_paths(&vault, &["Note.md".to_string()], &[])
        .unwrap();

    let ext_ev = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .expect("cross-process write + index must emit VaultIndexed")
        .unwrap();
    assert!(matches!(ext_ev, CoreEvent::VaultIndexed { .. }));
}
