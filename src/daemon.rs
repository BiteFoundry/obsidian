//! Lightweight single-instance background vault watcher & IPC daemon (`bitefoundry-obsidian daemon`).
//!
//! Uses `obsidian-cli` loopback/IPC metadata (`obsidian-daemon.json` + `obsidian-daemon.lock`),
//! keeps SQLite WAL + FTS5 index fresh in the background, and lets TUI/CLI attach or nudge re-indexing.

use std::{
    fs,
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{bail, Context, Result};
use bitefoundry_runtime::{
    constant_time_eq,
    daemon::{
        bind_ipc_listener, cleanup_owned_state_file, cleanup_stale_files,
        configure_detached_command, generate_ipc_secret, ipc_json_roundtrip, read_json_or_clean,
        read_limited_line, wait_for_file_removal, write_json_line, write_secret_file_atomic,
        DaemonPaths, IpcStream, IpcTransportConfig, StartupLockGuard, DEFAULT_IPC_CONNECT_TIMEOUT,
        DEFAULT_STARTUP_POLL_INTERVAL, DEFAULT_STARTUP_WAIT_TIMEOUT, DEFAULT_STOP_POLL_INTERVAL,
        DEFAULT_STOP_WAIT_TIMEOUT,
    },
};
use serde::{Deserialize, Serialize};
use tokio::{
    io::BufReader,
    sync::{broadcast, mpsc, watch},
};

use crate::{
    config::{AppConfig, IPC_SERVICE_NAME},
    models::CoreEvent,
    storage::Storage,
    sync::{self, FocusTarget, SyncCommand, SyncController},
    vault::resolve_active_vault,
};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub running: bool,
    pub pid: Option<u32>,
    pub version: Option<String>,
    pub service: String,
    pub transport: Option<String>,
    pub endpoint: Option<String>,
    pub vault_name: Option<String>,
    pub uptime_secs: Option<u64>,
    pub attached_clients: usize,
    pub last_sync_at: Option<String>,
    pub total_notes: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DaemonRuntimeInfo {
    pid: u32,
    version: String,
    service: String,
    transport: String,
    endpoint: String,
    secret: String,
    vault_name: String,
    #[serde(default)]
    vault_id: Option<String>,
    #[serde(default)]
    vault_path: Option<String>,
    started_at_unix: u64,
}

fn current_daemon_paths() -> DaemonPaths {
    DaemonPaths::prefixed(crate::config::config_dir(), "obsidian")
}

fn ipc_config() -> IpcTransportConfig {
    IpcTransportConfig::new("obsidian-cli", "obsidian-daemon.sock")
        .with_windows_named_pipe(false)
        .with_unix_socket(false)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ClientFrame {
    secret: String,
    op: ClientOp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientOp {
    Status,
    Reindex,
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ServerReply {
    Status { status: DaemonStatus },
    Ok { message: String },
    Error { message: String },
}

pub struct TuiDaemonConnection {
    pub sync_ctrl: SyncController,
    pub events_rx: mpsc::UnboundedReceiver<CoreEvent>,
    pub status: DaemonStatus,
}

/// Starts the background daemon process detached if not already running.
pub async fn start_daemon(vault_override: Option<&str>) -> Result<DaemonStatus> {
    let cfg = AppConfig::load();
    let requested_vault = resolve_active_vault(&cfg, vault_override)?;
    let paths = current_daemon_paths();
    let running_info = read_json_or_clean::<DaemonRuntimeInfo>(&paths.state_file);
    if let Ok(st) = query_status_at(&paths).await {
        if st.running {
            let same_vault = if let Some(ref info) = running_info {
                if let Some(ref running_id) = info.vault_id {
                    running_id == &requested_vault.id
                } else if let Some(ref running_path) = info.vault_path {
                    crate::config::normalize_path_key(Path::new(running_path))
                        == crate::config::normalize_path_key(&requested_vault.path)
                } else {
                    info.vault_name
                        .eq_ignore_ascii_case(requested_vault.display_name())
                }
            } else {
                st.vault_name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case(requested_vault.display_name()))
            };
            if same_vault {
                return Ok(st);
            }
            let running_name = st
                .vault_name
                .as_deref()
                .or_else(|| running_info.as_ref().map(|i| i.vault_name.as_str()))
                .unwrap_or("unknown");
            bail!(
                "Daemon is already running for vault '{}' (pid={}); cannot start for requested vault '{}'. Stop the running daemon first with `bitefoundry-obsidian daemon stop`.",
                running_name,
                st.pid.unwrap_or(0),
                requested_vault.display_name(),
            );
        }
    }

    let exe = std::env::current_exe().context("Unable to determine obsidian executable path")?;
    let mut cmd = std::process::Command::new(exe);
    if let Some(v) = vault_override {
        cmd.args(["--vault", v]);
    }
    cmd.args(["daemon", "run"]);
    configure_detached_command(&mut cmd);

    cmd.spawn()
        .context("Failed to spawn obsidian background daemon")?;

    let deadline = Instant::now() + DEFAULT_STARTUP_WAIT_TIMEOUT;
    while Instant::now() < deadline {
        if let Ok(st) = query_status_at(&paths).await {
            if st.running {
                return Ok(st);
            }
        }
        tokio::time::sleep(DEFAULT_STARTUP_POLL_INTERVAL).await;
    }

    bail!("Timed out waiting for bitefoundry-obsidian daemon to start")
}

/// Stops the running background daemon gracefully.
pub async fn stop_daemon() -> Result<bool> {
    let paths = current_daemon_paths();
    let Some(info) = read_json_or_clean::<DaemonRuntimeInfo>(&paths.state_file) else {
        return Ok(false);
    };
    let _ = send_rpc(&info, ClientOp::Shutdown).await;
    if wait_for_file_removal(
        &paths.state_file,
        DEFAULT_STOP_WAIT_TIMEOUT,
        DEFAULT_STOP_POLL_INTERVAL,
    )
    .await
    {
        return Ok(true);
    }
    cleanup_stale_files(
        &paths,
        Some(info.transport.as_str()),
        Some(info.endpoint.as_str()),
    );
    let _ = fs::remove_file(&paths.lock_file);
    Ok(true)
}

/// Queries current daemon status.
pub async fn daemon_status() -> Result<DaemonStatus> {
    query_status_at(&current_daemon_paths()).await
}

async fn query_status_at(paths: &DaemonPaths) -> Result<DaemonStatus> {
    let Some(info) = read_json_or_clean::<DaemonRuntimeInfo>(&paths.state_file) else {
        return Ok(DaemonStatus {
            running: false,
            service: IPC_SERVICE_NAME.to_string(),
            ..Default::default()
        });
    };

    match send_rpc(&info, ClientOp::Status).await {
        Ok(ServerReply::Status { status }) => Ok(status),
        _ => {
            cleanup_stale_files(
                paths,
                Some(info.transport.as_str()),
                Some(info.endpoint.as_str()),
            );
            Ok(DaemonStatus {
                running: false,
                service: IPC_SERVICE_NAME.to_string(),
                ..Default::default()
            })
        }
    }
}

/// Runs the foreground daemon event loop (invoked by `bitefoundry-obsidian daemon run`).
pub async fn run_daemon_foreground(cfg: AppConfig, vault_override: Option<String>) -> Result<()> {
    let paths = current_daemon_paths();
    let _lock = StartupLockGuard::acquire(&paths.lock_file).await?;

    let vault = resolve_active_vault(&cfg, vault_override.as_deref())?;
    if !vault.path.is_dir() {
        bail!("Vault directory does not exist: {}", vault.path.display());
    }
    let storage = Storage::open_default()?;
    let cached_notes = storage.note_count(&vault.id).unwrap_or(0);

    let mut bound = bind_ipc_listener(&ipc_config(), &paths.dir).await?;
    let secret = generate_ipc_secret();
    let started_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let info = DaemonRuntimeInfo {
        pid: std::process::id(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        service: IPC_SERVICE_NAME.to_string(),
        transport: bound.transport.clone(),
        endpoint: bound.endpoint.clone(),
        secret: secret.clone(),
        vault_name: vault.display_name().to_string(),
        vault_id: Some(vault.id.clone()),
        vault_path: Some(vault.path.to_string_lossy().into_owned()),
        started_at_unix: started_unix,
    };
    write_secret_file_atomic(&paths.state_file, &serde_json::to_vec_pretty(&info)?)?;

    let (events_tx, mut events_rx) = mpsc::unbounded_channel::<CoreEvent>();
    let sync_ctrl =
        sync::spawn_vault_watcher(vault.clone(), storage.clone(), cfg.watch_poll_ms, events_tx);

    let last_sync = Arc::new(Mutex::new((None, cached_notes)));
    let last_sync_bg = last_sync.clone();
    tokio::spawn(async move {
        while let Some(ev) = events_rx.recv().await {
            if let CoreEvent::VaultIndexed { stats } = ev {
                if let Ok(mut guard) = last_sync_bg.lock() {
                    *guard = (Some(chrono::Utc::now().to_rfc3339()), stats.total_notes);
                }
            }
        }
    });

    let (shutdown_tx, mut shutdown_rx) = broadcast::channel::<()>(4);
    let attached = Arc::new(AtomicUsize::new(0));

    loop {
        tokio::select! {
            _ = shutdown_rx.recv() => break,
            _ = tokio::signal::ctrl_c() => break,
            accept_res = bound.listener.accept() => {
                let Ok(stream) = accept_res else { continue };
                let info_c = info.clone();
                let sync_c = sync_ctrl.clone();
                let last_c = last_sync.clone();
                let shut_c = shutdown_tx.clone();
                let att_c = attached.clone();
                tokio::spawn(async move {
                    let _ = handle_client(stream, info_c, sync_c, last_c, shut_c, att_c).await;
                });
            }
        }
    }

    cleanup_owned_state_file::<DaemonRuntimeInfo, _>(
        &paths,
        &secret,
        |i| &i.secret,
        bound.unix_socket_path.as_deref(),
    );
    Ok(())
}

async fn handle_client(
    stream: IpcStream,
    info: DaemonRuntimeInfo,
    sync_ctrl: SyncController,
    last_sync: Arc<Mutex<(Option<String>, usize)>>,
    shutdown_tx: broadcast::Sender<()>,
    attached: Arc<AtomicUsize>,
) -> Result<()> {
    let (read_half, mut write_half) = tokio::io::split(stream);
    let mut reader = BufReader::new(read_half);
    let Some(line) = read_limited_line(&mut reader).await? else {
        return Ok(());
    };
    let frame: ClientFrame = match serde_json::from_str(line.trim()) {
        Ok(f) => f,
        Err(err) => {
            let reply = ServerReply::Error {
                message: format!("Invalid IPC frame: {err}"),
            };
            let _ = write_json_line(&mut write_half, &reply).await;
            return Ok(());
        }
    };
    if !constant_time_eq(frame.secret.as_bytes(), info.secret.as_bytes()) {
        let reply = ServerReply::Error {
            message: "Unauthorized IPC secret".to_string(),
        };
        let _ = write_json_line(&mut write_half, &reply).await;
        return Ok(());
    }

    let reply = match frame.op {
        ClientOp::Status => {
            let now_unix = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(info.started_at_unix);
            let (last_at, total_notes) = last_sync.lock().map(|g| g.clone()).unwrap_or((None, 0));
            ServerReply::Status {
                status: DaemonStatus {
                    running: true,
                    pid: Some(info.pid),
                    version: Some(info.version.clone()),
                    service: info.service.clone(),
                    transport: Some(info.transport.clone()),
                    endpoint: Some(info.endpoint.clone()),
                    vault_name: Some(info.vault_name.clone()),
                    uptime_secs: Some(now_unix.saturating_sub(info.started_at_unix)),
                    attached_clients: attached.load(Ordering::Relaxed),
                    last_sync_at: last_at,
                    total_notes: Some(total_notes),
                },
            }
        }
        ClientOp::Reindex => {
            sync_ctrl.reindex_now();
            ServerReply::Ok {
                message: "Reindex scheduled".to_string(),
            }
        }
        ClientOp::Shutdown => {
            let _ = shutdown_tx.send(());
            ServerReply::Ok {
                message: "Daemon shutting down".to_string(),
            }
        }
    };

    write_json_line(&mut write_half, &reply).await
}

async fn send_rpc(info: &DaemonRuntimeInfo, op: ClientOp) -> Result<ServerReply> {
    let frame = ClientFrame {
        secret: info.secret.clone(),
        op,
    };
    ipc_json_roundtrip(
        &ipc_config(),
        &info.transport,
        &info.endpoint,
        &frame,
        DEFAULT_IPC_CONNECT_TIMEOUT,
    )
    .await
}

/// Convenience helper for creating a disconnected mock handle in tests.
pub fn dummy_connection() -> TuiDaemonConnection {
    let (focus_tx, _focus_rx) = watch::channel(FocusTarget::default());
    let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel::<SyncCommand>();
    let (_ev_tx, ev_rx) = mpsc::unbounded_channel::<CoreEvent>();
    TuiDaemonConnection {
        sync_ctrl: SyncController::from_channels(focus_tx, cmd_tx),
        events_rx: ev_rx,
        status: DaemonStatus::default(),
    }
}
