//! Axum HTTP route handlers for `bitefoundry-obsidian serve`.

use axum::{
    extract::{Path as AxumPath, Query, State},
    http::StatusCode,
    Json,
};
use bitefoundry_serve::ApiError;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    config::VaultProfile,
    models::{push_warnings, CodedError, NoteDetail, TaskFilter},
    storage::Storage,
    vault::{
        frontmatter::frontmatter_warning,
        fs::{
            append_to_note, append_to_note_under_heading, create_note, ensure_daily_note,
            file_mtime_and_size, normalize_rel_path, overwrite_note, relativize_note_paths,
            remote_error_message, safe_vault_path, toggle_task_at_line_verified, vault_write_lock,
        },
    },
};

use super::{resolve_req_vault, resolve_req_vault_unsynced, spawn_blocking_api, RouterState};

pub(super) async fn handle_health(
    State(state): State<RouterState>,
) -> Result<Json<Value>, ApiError> {
    let storage = state.serve.storage.clone();
    let vault_id = state.serve.default_vault.id.clone();
    let notes = spawn_blocking_api(move || {
        storage
            .note_count(&vault_id)
            .map_err(|e| ApiError::internal(e.to_string()))
    })
    .await?;
    Ok(Json(json!({
        "ok": true,
        "service": "obsidian-cli",
        "version": env!("CARGO_PKG_VERSION"),
        "vault": state.serve.default_vault.display_name(),
        "vault_id": state.serve.default_vault.id,
        "notes": notes,
    })))
}

pub(super) async fn handle_list_vaults(
    State(state): State<RouterState>,
) -> Result<Json<Value>, ApiError> {
    let cfg = state.serve.cfg.clone();
    let default_id = state.serve.default_vault.id.clone();
    let storage = state.serve.storage.clone();
    let vaults = spawn_blocking_api(move || {
        storage
            .vault_summaries(&cfg, Some(&default_id))
            .map_err(|e| ApiError::internal(e.to_string()))
    })
    .await?;
    Ok(Json(json!({ "ok": true, "vaults": vaults })))
}

#[derive(Deserialize)]
pub(super) struct SearchQuery {
    q: Option<String>,
    limit: Option<usize>,
    vault: Option<String>,
}

pub(super) async fn handle_search(
    State(state): State<RouterState>,
    Query(q): Query<SearchQuery>,
) -> Result<Json<Value>, ApiError> {
    let vault = resolve_req_vault(&state, q.vault.as_deref()).await?;
    let query = q.q.unwrap_or_default();
    let limit = q.limit.unwrap_or(25).clamp(1, 200);
    let storage = state.serve.storage.clone();
    let q_for_task = query.clone();
    let hits = spawn_blocking_api(move || {
        storage
            .search_notes(&vault.id, &q_for_task, limit)
            .map_err(|e| ApiError::internal(e.to_string()))
    })
    .await?;
    Ok(Json(json!({
        "ok": true,
        "query": query,
        "count": hits.len(),
        "results": hits,
    })))
}

#[derive(Deserialize)]
pub(super) struct ListNotesQuery {
    folder: Option<String>,
    vault: Option<String>,
}

pub(super) async fn handle_list_notes(
    State(state): State<RouterState>,
    Query(q): Query<ListNotesQuery>,
) -> Result<Json<Value>, ApiError> {
    let vault = resolve_req_vault(&state, q.vault.as_deref()).await?;
    let storage = state.serve.storage.clone();
    let folder = q.folder;
    let notes = spawn_blocking_api(move || {
        storage
            .list_notes(&vault.id, folder.as_deref())
            .map_err(|e| ApiError::internal(e.to_string()))
    })
    .await?;
    Ok(Json(
        json!({ "ok": true, "count": notes.len(), "notes": notes }),
    ))
}

#[derive(Deserialize)]
pub(super) struct VaultOnlyQuery {
    vault: Option<String>,
}

pub(super) async fn handle_read_append_note(
    State(state): State<RouterState>,
    Query(q): Query<VaultOnlyQuery>,
) -> Result<Json<Value>, ApiError> {
    read_note_response(&state, "append", q.vault.as_deref()).await
}

pub(super) async fn handle_read_note(
    State(state): State<RouterState>,
    AxumPath(path): AxumPath<String>,
    Query(q): Query<VaultOnlyQuery>,
) -> Result<Json<Value>, ApiError> {
    read_note_response(&state, &path, q.vault.as_deref()).await
}

async fn read_note_response(
    state: &RouterState,
    note_ref: &str,
    vault_param: Option<&str>,
) -> Result<Json<Value>, ApiError> {
    let vault = resolve_req_vault(state, vault_param).await?;
    let storage = state.serve.storage.clone();
    let note_ref = note_ref.to_string();
    let detail = spawn_blocking_api(move || {
        remote_detail(&storage, &vault, &note_ref).map_err(|e| ApiError::not_found(e.to_string()))
    })
    .await?;
    let mut payload = json!({ "ok": true, "note": detail });
    push_warnings(&mut payload, frontmatter_warning(&detail.raw_markdown));
    Ok(Json(payload))
}

/// A note's detail for an HTTP client, with vault-relative attachment paths.
fn remote_detail(
    storage: &Storage,
    vault: &VaultProfile,
    note: &str,
) -> anyhow::Result<NoteDetail> {
    let mut detail = storage.load_note_detail(vault, note)?;
    relativize_note_paths(&mut detail, &vault.path);
    Ok(detail)
}

#[derive(Deserialize)]
pub(super) struct WriteNoteReq {
    content: String,
    #[serde(default)]
    overwrite: bool,
    if_mtime: Option<i64>,
    vault: Option<String>,
}

pub(super) async fn handle_write_append_note(
    State(state): State<RouterState>,
    Json(req): Json<WriteNoteReq>,
) -> Result<Json<Value>, ApiError> {
    write_note_response(&state, "append", req).await
}

pub(super) async fn handle_write_note(
    State(state): State<RouterState>,
    AxumPath(path): AxumPath<String>,
    Json(req): Json<WriteNoteReq>,
) -> Result<Json<Value>, ApiError> {
    write_note_response(&state, &path, req).await
}

/// Replaces an existing note's content, as MCP `write_note` does.
async fn write_note_response(
    state: &RouterState,
    note_ref: &str,
    req: WriteNoteReq,
) -> Result<Json<Value>, ApiError> {
    if !req.overwrite {
        return Err(ApiError::bad_request(
            "PUT replaces an existing note and requires \"overwrite\": true (POST /api/v1/notes creates a note)",
        ));
    }
    let vault = resolve_req_vault(state, req.vault.as_deref()).await?;
    let storage = state.serve.storage.clone();
    let note_ref = note_ref.to_string();
    let payload = spawn_blocking_api(move || {
        let _write_lock = vault_write_lock().map_err(|e| ApiError::internal(e.to_string()))?;
        let rel_path = storage
            .resolve_note_path(&vault.id, &note_ref)
            .map_err(|e| ApiError::not_found(e.to_string()))?;
        let (backup, mtime_ms) = overwrite_note(&vault.path, &rel_path, &req.content, req.if_mtime)
            .map_err(|e| match e.downcast_ref::<CodedError>().map(|c| c.code) {
                Some("conflict") => ApiError::conflict(e.to_string()),
                _ => ApiError::internal(remote_error_message(&e, &vault.path)),
            })?;
        let warning = storage.index_saved(&vault, std::slice::from_ref(&rel_path));
        let mut payload = json!({
            "ok": true,
            "rel_path": rel_path,
            "mtime_ms": mtime_ms,
            "backup_path": normalize_rel_path(backup.strip_prefix(&vault.path).unwrap_or(&backup)),
        });
        push_warnings(&mut payload, warning);
        Ok(payload)
    })
    .await?;
    Ok(Json(payload))
}

#[derive(Deserialize)]
pub(super) struct CreateNoteReq {
    title: String,
    folder: Option<String>,
    content: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    vault: Option<String>,
}

pub(super) async fn handle_create_note(
    State(state): State<RouterState>,
    Json(req): Json<CreateNoteReq>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let vault = resolve_req_vault(&state, req.vault.as_deref()).await?;
    let storage = state.serve.storage.clone();
    let payload = spawn_blocking_api(move || {
        let _write_lock = vault_write_lock().map_err(|e| ApiError::internal(e.to_string()))?;
        let (rel_path, _) = create_note(
            &vault.path,
            &req.title,
            req.folder.as_deref(),
            req.content.as_deref(),
            &req.tags,
        )
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
        let warning = storage.index_saved(&vault, std::slice::from_ref(&rel_path));
        let detail = remote_detail(&storage, &vault, &rel_path).ok();
        let mut payload = json!({ "ok": true, "rel_path": rel_path, "note": detail });
        push_warnings(&mut payload, warning);
        Ok(payload)
    })
    .await?;
    Ok((StatusCode::CREATED, Json(payload)))
}

#[derive(Deserialize)]
pub(super) struct AppendNoteReq {
    note: String,
    text: String,
    heading: Option<String>,
    vault: Option<String>,
}

pub(super) async fn handle_append_note(
    State(state): State<RouterState>,
    Json(req): Json<AppendNoteReq>,
) -> Result<Json<Value>, ApiError> {
    let vault = resolve_req_vault(&state, req.vault.as_deref()).await?;
    let storage = state.serve.storage.clone();
    let payload = spawn_blocking_api(move || {
        let _write_lock = vault_write_lock().map_err(|e| ApiError::internal(e.to_string()))?;
        let rel_path = storage
            .resolve_note_path(&vault.id, &req.note)
            .map_err(|e| ApiError::not_found(e.to_string()))?;
        let abs = safe_vault_path(&vault.path, &rel_path)
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
        match req.heading.as_deref() {
            Some(h) => append_to_note_under_heading(&abs, &req.text, h),
            None => append_to_note(&abs, &req.text),
        }
        .map_err(|e| match e.downcast_ref::<CodedError>().map(|c| c.code) {
            Some("not_found") => ApiError::not_found(e.to_string()),
            Some("invalid_argument") => ApiError::bad_request(e.to_string()),
            _ => ApiError::internal(e.to_string()),
        })?;
        let warning = storage.index_saved(&vault, std::slice::from_ref(&rel_path));
        let mut payload = json!({ "ok": true, "rel_path": rel_path });
        push_warnings(&mut payload, warning);
        Ok(payload)
    })
    .await?;
    Ok(Json(payload))
}

#[derive(Deserialize)]
pub(super) struct DailyReq {
    date: Option<String>,
    append: Option<String>,
    vault: Option<String>,
}

pub(super) async fn handle_daily_note(
    State(state): State<RouterState>,
    body: Option<Json<DailyReq>>,
) -> Result<Json<Value>, ApiError> {
    let req = body.map(|b| b.0).unwrap_or(DailyReq {
        date: None,
        append: None,
        vault: None,
    });
    let vault = resolve_req_vault(&state, req.vault.as_deref()).await?;
    let storage = state.serve.storage.clone();
    let payload = spawn_blocking_api(move || {
        let _write_lock = vault_write_lock().map_err(|e| ApiError::internal(e.to_string()))?;
        let (rel_path, abs_path, created) = ensure_daily_note(&vault, req.date.as_deref())
            .map_err(|e| {
                let invalid = e
                    .downcast_ref::<CodedError>()
                    .is_some_and(|c| c.code == "invalid_argument");
                if invalid {
                    ApiError::bad_request(e.to_string())
                } else {
                    ApiError::internal(e.to_string())
                }
            })?;
        if let Some(text) = req.append.as_deref().filter(|s| !s.trim().is_empty()) {
            append_to_note(&abs_path, text).map_err(|e| ApiError::internal(e.to_string()))?;
        }
        let warning = storage.index_saved(&vault, std::slice::from_ref(&rel_path));
        let detail = remote_detail(&storage, &vault, &rel_path).ok();
        let yaml_warning = detail
            .as_ref()
            .and_then(|d| frontmatter_warning(&d.raw_markdown));
        let mut payload = json!({
            "ok": true,
            "rel_path": rel_path,
            "created": created,
            "note": detail,
        });
        push_warnings(&mut payload, warning);
        push_warnings(&mut payload, yaml_warning);
        Ok(payload)
    })
    .await?;
    Ok(Json(payload))
}

#[derive(Deserialize)]
pub(super) struct BacklinksQuery {
    note: String,
    vault: Option<String>,
}

pub(super) async fn handle_backlinks(
    State(state): State<RouterState>,
    Query(q): Query<BacklinksQuery>,
) -> Result<Json<Value>, ApiError> {
    let vault = resolve_req_vault(&state, q.vault.as_deref()).await?;
    let storage = state.serve.storage.clone();
    let payload = spawn_blocking_api(move || {
        let rel_path = storage
            .resolve_note_path(&vault.id, &q.note)
            .map_err(|e| ApiError::not_found(e.to_string()))?;
        let backlinks = storage
            .get_backlinks(&vault.id, &rel_path)
            .map_err(|e| ApiError::internal(e.to_string()))?;
        Ok(json!({
            "ok": true,
            "note": rel_path,
            "count": backlinks.len(),
            "backlinks": backlinks,
        }))
    })
    .await?;
    Ok(Json(payload))
}

#[derive(Deserialize)]
pub(super) struct GraphQuery {
    note: Option<String>,
    depth: Option<usize>,
    vault: Option<String>,
}

pub(super) async fn handle_graph(
    State(state): State<RouterState>,
    Query(q): Query<GraphQuery>,
) -> Result<Json<Value>, ApiError> {
    let vault = resolve_req_vault(&state, q.vault.as_deref()).await?;
    let depth = q.depth.unwrap_or(2).clamp(1, 5);
    let storage = state.serve.storage.clone();
    let graph = spawn_blocking_api(move || {
        let center = match q.note.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(n) => Some(
                storage
                    .resolve_note_path(&vault.id, n)
                    .map_err(|e| ApiError::not_found(e.to_string()))?,
            ),
            None => None,
        };
        storage
            .get_graph(&vault, center.as_deref(), depth)
            .map_err(|e| ApiError::internal(e.to_string()))
    })
    .await?;
    Ok(Json(json!({ "ok": true, "graph": graph })))
}

#[derive(Deserialize)]
pub(super) struct TagsQuery {
    tag: Option<String>,
    vault: Option<String>,
}

pub(super) async fn handle_tags(
    State(state): State<RouterState>,
    Query(q): Query<TagsQuery>,
) -> Result<Json<Value>, ApiError> {
    let vault = resolve_req_vault(&state, q.vault.as_deref()).await?;
    let storage = state.serve.storage.clone();
    let payload = spawn_blocking_api(move || {
        if let Some(tag) = q.tag.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let notes = storage
                .find_by_tag(&vault.id, tag)
                .map_err(|e| ApiError::internal(e.to_string()))?;
            Ok(json!({
                "ok": true,
                "tag": tag.trim_start_matches('#'),
                "count": notes.len(),
                "notes": notes,
            }))
        } else {
            let tags = storage
                .list_tags(&vault.id)
                .map_err(|e| ApiError::internal(e.to_string()))?;
            Ok(json!({ "ok": true, "count": tags.len(), "tags": tags }))
        }
    })
    .await?;
    Ok(Json(payload))
}

#[derive(Deserialize)]
pub(super) struct TasksQuery {
    status: Option<String>,
    note: Option<String>,
    vault: Option<String>,
}

pub(super) async fn handle_tasks(
    State(state): State<RouterState>,
    Query(q): Query<TasksQuery>,
) -> Result<Json<Value>, ApiError> {
    let vault = resolve_req_vault(&state, q.vault.as_deref()).await?;
    let filter = match q
        .status
        .as_deref()
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("open") => TaskFilter::Open,
        Some("done") => TaskFilter::Done,
        _ => TaskFilter::All,
    };
    let storage = state.serve.storage.clone();
    let tasks = spawn_blocking_api(move || {
        let note_path = match q.note.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(n) => Some(
                storage
                    .resolve_note_path(&vault.id, n)
                    .map_err(|e| ApiError::not_found(e.to_string()))?,
            ),
            None => None,
        };
        storage
            .list_tasks(&vault.id, filter, note_path.as_deref())
            .map_err(|e| ApiError::internal(e.to_string()))
    })
    .await?;
    Ok(Json(
        json!({ "ok": true, "count": tasks.len(), "tasks": tasks }),
    ))
}

#[derive(Deserialize)]
pub(super) struct ToggleTaskReq {
    note: String,
    line: usize,
    expected_text: Option<String>,
    expected_checked: Option<bool>,
    expected_mtime_ms: Option<i64>,
    vault: Option<String>,
}

pub(super) async fn handle_toggle_task(
    State(state): State<RouterState>,
    Json(req): Json<ToggleTaskReq>,
) -> Result<Json<Value>, ApiError> {
    let vault = resolve_req_vault(&state, req.vault.as_deref()).await?;
    let storage = state.serve.storage.clone();
    let payload = spawn_blocking_api(move || {
        let _write_lock = vault_write_lock().map_err(|e| ApiError::internal(e.to_string()))?;
        let rel_path = storage
            .resolve_note_path(&vault.id, &req.note)
            .map_err(|e| ApiError::not_found(e.to_string()))?;
        let abs = safe_vault_path(&vault.path, &rel_path)
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
        if let Some(expected_mtime) = req.expected_mtime_ms {
            let (actual_mtime, _) = file_mtime_and_size(&abs);
            if actual_mtime != expected_mtime {
                return Err(ApiError::conflict(format!(
                    "Task conflict: note '{rel_path}' modified externally (expected mtime_ms {expected_mtime}, found {actual_mtime})"
                )));
            }
        }
        let checked = toggle_task_at_line_verified(
            &abs,
            req.line,
            req.expected_text.as_deref(),
            req.expected_checked,
        )
        .map_err(|e| {
            let msg = e.to_string();
            if msg.starts_with("Task conflict") {
                ApiError::conflict(msg)
            } else {
                ApiError::bad_request(msg)
            }
        })?;
        let warning = storage.index_saved(&vault, std::slice::from_ref(&rel_path));
        let mut payload = json!({
            "ok": true,
            "rel_path": rel_path,
            "line": req.line,
            "checked": checked,
        });
        push_warnings(&mut payload, warning);
        Ok(payload)
    })
    .await?;
    Ok(Json(payload))
}

pub(super) async fn handle_reindex(
    State(state): State<RouterState>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, ApiError> {
    let vault_spec = body
        .as_ref()
        .and_then(|v| v.0.get("vault"))
        .and_then(|v| v.as_str());
    let vault = resolve_req_vault_unsynced(&state.serve, vault_spec)?;
    let storage = state.serve.storage.clone();
    let stats = spawn_blocking_api(move || {
        storage
            .reindex_vault(&vault)
            .map_err(|e| ApiError::internal(e.to_string()))
    })
    .await?;
    Ok(Json(json!({ "ok": true, "stats": stats })))
}
