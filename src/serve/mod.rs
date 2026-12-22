//! Local HTTP JSON API server (`bitefoundry-obsidian serve`, default `:8792`),
//! powered by `axum` and [`bitefoundry_serve`].
//!
//! Endpoints:
//! - `GET  /health`
//! - `GET  /api/v1/vaults`
//! - `GET  /api/v1/search?q=...&limit=...`
//! - `GET  /api/v1/notes?folder=...`
//! - `GET  /api/v1/notes/{*path}`
//! - `PUT  /api/v1/notes/{*path}` (`"overwrite": true`; the previous content is copied to `.trash/`)
//! - `POST /api/v1/notes`
//! - `POST /api/v1/notes/append`
//! - `POST /api/v1/daily`
//! - `GET  /api/v1/backlinks?note=...`
//! - `GET  /api/v1/graph?note=...&depth=2`
//! - `GET  /api/v1/tags?tag=...`
//! - `GET  /api/v1/tasks?status=open|done|all&note=...`
//! - `POST /api/v1/tasks/toggle`
//! - `POST /api/v1/reindex`
//! - `POST /mcp` (streamable HTTP MCP; read-only unless `--mcp-allow-write`)

mod routes;

#[cfg(test)]
mod tests;

use std::{
    net::{Ipv6Addr, SocketAddr},
    sync::Arc,
};

use anyhow::{bail, Context, Result};
use axum::{
    http::StatusCode,
    routing::{get, post},
    Router,
};
pub use bitefoundry_serve::ApiError;
use bitefoundry_serve::{
    generate_session_token, harden_router, shutdown_signal, validate_bind_and_auth, AuthConfig,
    HardenedServeConfig, RequestGuardConfig, ServeAuth, ServeConfigError,
};

use crate::{
    config::{AppConfig, VaultProfile},
    mcp::McpServer,
    storage::Storage,
    sync::start_server_watcher,
    vault::resolve_request_vault,
};

#[derive(Clone)]
pub struct ServeState {
    pub cfg: AppConfig,
    pub default_vault: VaultProfile,
    pub storage: Storage,
    pub token: Option<String>,
}

#[derive(Clone)]
pub(super) struct RouterState {
    pub(super) serve: Arc<ServeState>,
}

/// Request-origin policy of the HTTP API. The default accepts loopback hosts only and refuses
/// foreign origins and `Sec-Fetch-Site: cross-site` requests.
#[derive(Debug, Clone, Default)]
pub struct ServePolicy {
    /// Extra `Host` header names accepted besides `127.0.0.1`, `localhost` and `[::1]`.
    pub extra_hosts: Vec<String>,
    /// Exact browser origins (`scheme://host[:port]`) allowed to call the API cross-origin.
    pub allowed_origins: Vec<String>,
    /// The `POST /mcp` endpoint.
    pub mcp: McpHttpOptions,
}

/// What the `POST /mcp` endpoint offers: read-only tools and the kit's output budget unless
/// `--mcp-allow-write` / `--mcp-max-output-chars` are given.
#[derive(Debug, Clone, Copy)]
pub struct McpHttpOptions {
    pub allow_write: bool,
    pub max_output_chars: usize,
}

impl Default for McpHttpOptions {
    fn default() -> Self {
        Self {
            allow_write: false,
            max_output_chars: bitefoundry_mcp::DEFAULT_MAX_OUTPUT_CHARS,
        }
    }
}

/// Launch options for [`run_http_server_with_options`].
#[derive(Debug, Clone, Default)]
pub struct ServeOptions {
    /// Bearer token required on `/api/v1/*`. Blank counts as unset.
    pub token: Option<String>,
    /// Serve a loopback bind without any token instead of generating one.
    pub allow_keyless: bool,
    /// Exact browser origins allowed cross-origin (`--allow-origin` / `--cors-origin`).
    pub allow_origins: Vec<String>,
    /// Extra `Host` header names to accept (`--allow-host`).
    pub allow_hosts: Vec<String>,
    /// The `POST /mcp` endpoint (`--mcp-allow-write`, `--mcp-max-output-chars`).
    pub mcp: McpHttpOptions,
}

impl ServeOptions {
    fn to_shared(&self, bind: &str, port: u16) -> bitefoundry_serve::ServeOptions {
        bitefoundry_serve::ServeOptions {
            bind: bind.to_string(),
            port,
            token: self.token.clone(),
            allow_keyless: self.allow_keyless,
            allowed_origins: self.allow_origins.clone(),
            accept_x_api_key: false,
            foreign_host_status: StatusCode::FORBIDDEN,
        }
    }
}

fn validate_allow_host(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!(
            "Invalid --allow-host value '{raw}'. Pass a host name or IP address such as 192.168.1.20."
        );
    }
    if trimmed.parse::<Ipv6Addr>().is_ok() {
        return Ok(trimmed.to_string());
    }
    if trimmed.ends_with(':')
        || trimmed.contains(['/', '@', '?', '#', '\\', ' '])
        || trimmed.bytes().any(|b| b.is_ascii_control())
    {
        bail!(
            "Invalid --allow-host value '{raw}'. Pass a host name or IP address such as 192.168.1.20."
        );
    }
    Ok(trimmed.to_string())
}

fn build_inner_router(state: Arc<ServeState>, mcp: McpHttpOptions) -> Router {
    let mcp_server = McpServer::new(
        state.cfg.clone(),
        state.default_vault.clone(),
        state.storage.clone(),
    );
    let router_state = RouterState { serve: state };
    Router::new()
        .route("/health", get(routes::handle_health))
        .route("/api/v1/vaults", get(routes::handle_list_vaults))
        .route("/api/v1/search", get(routes::handle_search))
        .route(
            "/api/v1/notes",
            get(routes::handle_list_notes).post(routes::handle_create_note),
        )
        // The static route wins over the wildcard, so it also reads and writes `append.md`.
        .route(
            "/api/v1/notes/append",
            get(routes::handle_read_append_note)
                .post(routes::handle_append_note)
                .put(routes::handle_write_append_note),
        )
        .route(
            "/api/v1/notes/{*path}",
            get(routes::handle_read_note).put(routes::handle_write_note),
        )
        .route("/api/v1/daily", post(routes::handle_daily_note))
        .route("/api/v1/backlinks", get(routes::handle_backlinks))
        .route("/api/v1/graph", get(routes::handle_graph))
        .route("/api/v1/tags", get(routes::handle_tags))
        .route("/api/v1/tasks", get(routes::handle_tasks))
        .route("/api/v1/tasks/toggle", post(routes::handle_toggle_task))
        .route("/api/v1/reindex", post(routes::handle_reindex))
        .with_state(router_state)
        .merge(mcp_server.http_router(mcp.allow_write, mcp.max_output_chars))
}

/// Builds the API router with the default loopback-only [`ServePolicy`].
pub fn build_router(state: Arc<ServeState>) -> Router {
    build_router_with_policy(state, ServePolicy::default())
}

/// Builds the API router. No CORS headers are sent unless `policy.allowed_origins` lists an
/// exact origin; every route sits behind the Host/Origin/`Sec-Fetch-Site` guard and every
/// `/api/v1/*` route requires constant-time Bearer auth when `state.token` is set.
pub fn build_router_with_policy(state: Arc<ServeState>, policy: ServePolicy) -> Router {
    let auth = match state
        .token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
    {
        Some(tok) => ServeAuth::Token(tok),
        None => ServeAuth::Keyless,
    };
    let guard = RequestGuardConfig::new(true, &policy.allowed_origins, StatusCode::FORBIDDEN)
        .with_allowed_hosts(policy.extra_hosts);
    let hardened_cfg = HardenedServeConfig::new(guard, AuthConfig::new(auth));
    harden_router(build_inner_router(state, policy.mcp), &hardened_cfg)
}

/// Generates a 32-byte random Bearer token (64 hex characters) from the OS CSPRNG.
pub fn generate_serve_token() -> String {
    generate_session_token()
}

/// Decides the Bearer token for a bind address. Returns `(token, generated)`.
///
/// - an explicit non-blank token is used as given (cannot be combined with `allow_keyless`);
/// - a non-loopback bind without a token is refused (`--allow-keyless` does not lift this);
/// - a loopback bind without a token gets a freshly generated one, unless `allow_keyless`.
pub fn resolve_serve_token(
    addr: &SocketAddr,
    token: Option<String>,
    allow_keyless: bool,
) -> Result<(Option<String>, bool)> {
    let opts = bitefoundry_serve::ServeOptions {
        bind: addr.ip().to_string(),
        port: addr.port(),
        token,
        allow_keyless,
        ..bitefoundry_serve::ServeOptions::default()
    };
    let (_addr, auth) = validate_bind_and_auth(&opts)?;
    Ok((auth.token().map(str::to_string), auth.is_generated()))
}

pub async fn run_http_server(
    cfg: AppConfig,
    vault: VaultProfile,
    storage: Storage,
    bind: &str,
    port: u16,
    token: Option<String>,
) -> Result<()> {
    let opts = ServeOptions {
        token,
        ..ServeOptions::default()
    };
    run_http_server_with_options(cfg, vault, storage, bind, port, opts).await
}

pub async fn run_http_server_with_options(
    cfg: AppConfig,
    vault: VaultProfile,
    storage: Storage,
    bind: &str,
    port: u16,
    opts: ServeOptions,
) -> Result<()> {
    // Every refusal happens before the vault is scanned or the socket is bound.
    let mut allowed_hosts = Vec::with_capacity(opts.allow_hosts.len());
    for host in &opts.allow_hosts {
        allowed_hosts.push(validate_allow_host(host)?);
    }
    let shared_opts = opts.to_shared(bind, port);
    let (addr, mut hardened_cfg) =
        HardenedServeConfig::from_options(&shared_opts).map_err(|err| match err {
            ServeConfigError::NonLoopbackRequiresToken { addr }
            | ServeConfigError::NonLoopbackKeylessForbidden { addr } => anyhow::anyhow!(
                "Refusing to serve on {addr} without --token. Bind to 127.0.0.1 or pass --token."
            ),
            ServeConfigError::InvalidOrigin { origin } => anyhow::anyhow!(
                "Invalid --allow-origin value '{origin}'. Pass one exact origin such as https://app.example.com; wildcards and paths are not supported."
            ),
            other => anyhow::Error::new(other),
        })?;
    if !allowed_hosts.is_empty() {
        hardened_cfg.guard = hardened_cfg.guard.with_allowed_hosts(allowed_hosts);
    }

    let _watcher = start_server_watcher(vault.clone(), storage.clone(), cfg.watch_poll_ms).await;

    let state = Arc::new(ServeState {
        cfg,
        default_vault: vault.clone(),
        storage,
        token: hardened_cfg.auth.auth.token().map(str::to_string),
    });
    let app = harden_router(build_inner_router(state, opts.mcp), &hardened_cfg);

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("Failed to bind HTTP server on {addr}"))?;
    let local_addr = listener.local_addr().unwrap_or(addr);
    eprintln!(
        "obsidian HTTP API listening on http://{local_addr} (vault: {})",
        vault.display_name()
    );
    match &hardened_cfg.auth.auth {
        ServeAuth::GeneratedToken(token) => {
            eprintln!("obsidian HTTP API token (generated for this run): {token}");
            eprintln!(
                "  Send it as `Authorization: Bearer <token>` on /api/v1/* requests. Pass --token to choose your own, or --allow-keyless to serve loopback without a token."
            );
        }
        ServeAuth::Keyless => eprintln!(
            "warning: serving without a token (--allow-keyless): any local process can read and write this vault."
        ),
        ServeAuth::Token(_) => {}
    }
    eprintln!(
        "MCP endpoint: POST http://{local_addr}/mcp ({})",
        if opts.mcp.allow_write {
            "write tools enabled"
        } else {
            "read-only; --mcp-allow-write enables write tools"
        }
    );

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("HTTP server error")?;
    Ok(())
}

pub(super) fn resolve_req_vault_unsynced(
    state: &ServeState,
    vault_param: Option<&str>,
) -> Result<VaultProfile, ApiError> {
    match vault_param.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(state.default_vault.clone()),
        Some(spec) => resolve_request_vault(&state.cfg, &state.default_vault, spec)
            .map_err(|e| ApiError::not_found(e.to_string())),
    }
}

pub(super) async fn resolve_req_vault(
    state: &RouterState,
    vault_param: Option<&str>,
) -> Result<VaultProfile, ApiError> {
    let vault = resolve_req_vault_unsynced(&state.serve, vault_param)?;
    let storage = state.serve.storage.clone();
    let target = vault.clone();
    if !matches!(
        tokio::task::spawn_blocking(move || storage.sync_vault_if_stale(&target)).await,
        Ok(Ok(()))
    ) {
        eprintln!("Warning: vault sync failed, search index may be stale");
    }
    Ok(vault)
}

pub(super) async fn spawn_blocking_api<T, F>(f: F) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, ApiError> + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
}
