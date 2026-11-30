//! Lightweight single-instance background vault watcher & IPC daemon (`bitefoundry-obsidian daemon`).
//!
//! Thin Obsidian wrapper backed by [`bitefoundry_runtime::daemon`] (`obsidian-daemon.json` +
//! `obsidian-daemon.lock`), keeping SQLite WAL + FTS5 index fresh in the background and letting
//! CLI/TUI attach, query status, or trigger re-indexing.

use std::{
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
};

use anyhow::{bail, Result};
use bitefoundry_runtime::daemon::{
    ensure_daemon_started_at, now_rfc3339, query_daemon_status_at, read_json_or_clean,
    stop_daemon_at, try_connect_tui_at, DaemonBackend, DaemonClient, DaemonHost, DaemonHostConfig,
    DaemonPaths, DaemonRuntimeInfo, DaemonStartConfig, DaemonStatus as RuntimeDaemonStatus,
    IpcTransportConfig, ScopeMatchPolicy, SyncStatusSnapshot, TuiConnectOptions,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{mpsc, watch};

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

impl DaemonStatus {
    fn from_runtime(rt: RuntimeDaemonStatus) -> Self {
        let vault_name = rt
            .extra
            .get("vault_name")
            .and_then(serde_json::Value::as_str)
            .map(ToString::to_string);
        let total_notes = if rt.running {
            rt.extra
                .get("total_notes")
                .and_then(serde_json::Value::as_u64)
                .map(|n| n as usize)
        } else {
            None
        };
        Self {
            running: rt.running,
            pid: rt.pid,
            version: rt.version,
            service: IPC_SERVICE_NAME.to_string(),
            transport: rt.transport,
            endpoint: rt.endpoint,
            vault_name,
            uptime_secs: rt.uptime_secs,
            attached_clients: rt.attached_clients,
            last_sync_at: rt.last_sync_at,
            total_notes,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ObsidianDaemonCmd {
    Reindex,
}

struct ObsidianDaemonBackend {
    sync_ctrl: SyncController,
    vault_name: String,
    total_notes: AtomicUsize,
}

impl DaemonBackend<ObsidianDaemonCmd, (), CoreEvent> for ObsidianDaemonBackend {
    fn on_command(&self, cmd: ObsidianDaemonCmd) -> std::result::Result<(), String> {
        match cmd {
            ObsidianDaemonCmd::Reindex => {
                self.sync_ctrl.reindex_now();
                Ok(())
            }
        }
    }

    fn apply_event_to_status(&self, event: &CoreEvent, status: &mut SyncStatusSnapshot) {
        if let CoreEvent::VaultIndexed { stats } = event {
            status.last_sync_at = Some(now_rfc3339());
            self.total_notes.store(stats.total_notes, Ordering::Relaxed);
        }
    }

    fn populate_status_extra(&self, status: &mut RuntimeDaemonStatus) {
        status.extra = json!({
            "vault_name": self.vault_name,
            "total_notes": self.total_notes.load(Ordering::Relaxed),
        });
    }
}

fn current_daemon_paths() -> DaemonPaths {
    DaemonPaths::prefixed(crate::config::config_dir(), "obsidian")
}

fn ipc_config() -> IpcTransportConfig {
    IpcTransportConfig::new("obsidian-cli", "obsidian-daemon.sock")
        .with_windows_named_pipe(false)
        .with_unix_socket(false)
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
    let transport = ipc_config();
    let running_info = read_json_or_clean::<DaemonRuntimeInfo>(&paths.state_file);

    if let Ok(rt) = query_daemon_status_at(&paths, &transport).await {
        if rt.running {
            let st = DaemonStatus::from_runtime(rt);
            let same_vault = if let Some(ref info) = running_info {
                if let Some(ref running_id) = info.scope {
                    running_id == &requested_vault.id
                } else if let Some(running_path) = info
                    .extra
                    .get("vault_path")
                    .and_then(serde_json::Value::as_str)
                {
                    crate::config::normalize_path_key(Path::new(running_path))
                        == crate::config::normalize_path_key(&requested_vault.path)
                } else {
                    info.extra
                        .get("vault_name")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|n| n.eq_ignore_ascii_case(requested_vault.display_name()))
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
                .or_else(|| {
                    running_info
                        .as_ref()
                        .and_then(|i| i.extra.get("vault_name"))
                        .and_then(serde_json::Value::as_str)
                })
                .unwrap_or("unknown");
            bail!(
                "Daemon is already running for vault '{}' (pid={}); cannot start for requested vault '{}'. Stop the running daemon first with `bitefoundry-obsidian daemon stop`.",
                running_name,
                st.pid.unwrap_or(0),
                requested_vault.display_name(),
            );
        }
    }

    let mut args = Vec::new();
    if let Some(v) = vault_override {
        args.push("--vault".to_string());
        args.push(v.to_string());
    }
    args.push("daemon".to_string());
    args.push("run".to_string());

    let start_cfg = DaemonStartConfig::new()
        .with_args(args)
        .with_expected_scope(Some(requested_vault.id.clone()))
        .with_scope_policy(ScopeMatchPolicy::Permissive);

    let rt = ensure_daemon_started_at(&paths, &transport, &start_cfg).await?;
    Ok(DaemonStatus::from_runtime(rt))
}

/// Stops the running background daemon gracefully.
pub async fn stop_daemon() -> Result<bool> {
    stop_daemon_at(&current_daemon_paths(), &ipc_config()).await
}

/// Queries current daemon status.
pub async fn daemon_status() -> Result<DaemonStatus> {
    let rt = query_daemon_status_at(&current_daemon_paths(), &ipc_config()).await?;
    Ok(DaemonStatus::from_runtime(rt))
}

/// Attempts to attach a streaming TUI client to an already-running daemon for `vault_id`.
pub async fn try_connect_tui(
    vault_id: &str,
) -> Option<DaemonClient<ObsidianDaemonCmd, (), CoreEvent>> {
    let opts = TuiConnectOptions::new()
        .with_version(env!("CARGO_PKG_VERSION"))
        .with_scope(Some(vault_id))
        .with_scope_policy(ScopeMatchPolicy::Permissive);
    try_connect_tui_at(&current_daemon_paths(), &ipc_config(), &opts).await
}

/// Runs the foreground daemon event loop (invoked by `bitefoundry-obsidian daemon run`).
pub async fn run_daemon_foreground(cfg: AppConfig, vault_override: Option<String>) -> Result<()> {
    let paths = current_daemon_paths();
    let vault = resolve_active_vault(&cfg, vault_override.as_deref())?;
    if !vault.path.is_dir() {
        bail!("Vault directory does not exist: {}", vault.path.display());
    }
    let storage = Storage::open_default()?;
    let cached_notes = storage.note_count(&vault.id).unwrap_or(0);

    let (events_tx, events_rx) = mpsc::unbounded_channel::<CoreEvent>();
    let sync_ctrl =
        sync::spawn_vault_watcher(vault.clone(), storage.clone(), cfg.watch_poll_ms, events_tx);

    let backend = ObsidianDaemonBackend {
        sync_ctrl,
        vault_name: vault.display_name().to_string(),
        total_notes: AtomicUsize::new(cached_notes),
    };
    let host_cfg = DaemonHostConfig::new(paths, ipc_config(), env!("CARGO_PKG_VERSION"))
        .with_scope(Some(vault.id.clone()))
        .with_runtime_extra(json!({
            "vault_name": vault.display_name(),
            "vault_id": vault.id,
            "vault_path": vault.path.to_string_lossy(),
        }));

    let host = DaemonHost::bind(host_cfg, backend).await?;
    host.serve_with_events(events_rx).await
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
