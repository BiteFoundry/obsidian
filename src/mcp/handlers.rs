//! MCP tool dispatch handlers and typed argument validation via [`bitefoundry_mcp::Args`].

use std::{collections::BTreeMap, fs};

use anyhow::{anyhow, bail, Result};
use bitefoundry_mcp::Args;
use serde_json::{json, Value};

use crate::{
    config::VaultProfile,
    models::{push_warnings, NoteDetail, NoteOmittedCounts, TaskFilter},
    vault::{
        frontmatter::frontmatter_warning,
        fs::{
            append_to_note, append_to_note_under_heading, check_note_mtime, create_note,
            ensure_daily_note, file_mtime_and_size, move_note_to_trash, normalize_rel_path,
            overwrite_note, relativize_note_paths, remote_error_message, safe_vault_path,
            toggle_task_at_line_verified, update_note_frontmatter, vault_write_lock,
        },
        resolve_request_vault_optional,
    },
};

use super::McpServer;

fn resolve_vault_unsynced(server: &McpServer, args: &Args<'_>) -> Result<VaultProfile> {
    match args.optional_str("vault")? {
        None => server.default_vault.clone().ok_or_else(|| {
            anyhow!(
                "No Obsidian vault configured. Run 'bitefoundry-obsidian vaults add <path>' or pass the 'vault' argument."
            )
        }),
        Some(spec) => {
            resolve_request_vault_optional(&server.cfg, server.default_vault.as_ref(), &spec)
        }
    }
}

fn resolve_vault(server: &McpServer, args: &Args<'_>) -> Result<VaultProfile> {
    let vault = resolve_vault_unsynced(server, args)?;
    if server.storage.sync_vault_if_stale(&vault).is_err() {
        eprintln!("Warning: vault sync failed, search index may be stale");
    }
    Ok(vault)
}

/// Response for a note this request saved, with a warning when indexing it failed.
fn saved(server: &McpServer, vault: &VaultProfile, rel_path: &str, mut payload: Value) -> Value {
    push_warnings(
        &mut payload,
        server.storage.index_saved(vault, &[rel_path.to_string()]),
    );
    payload
}

/// Full note detail; a remote client gets vault-relative attachment paths.
fn note_detail(server: &McpServer, vault: &VaultProfile, note: &str) -> Result<NoteDetail> {
    let mut detail = server.storage.load_note_detail(vault, note)?;
    if server.remote {
        relativize_note_paths(&mut detail, &vault.path);
    }
    Ok(detail)
}

pub(super) fn dispatch_tool(server: &McpServer, name: &str, raw_args: &Value) -> Result<Value> {
    let args = Args::new(raw_args)?;
    match dispatch(server, name, &args) {
        // A remote client sees an error's causes, with vault paths shown relative to the vault.
        Err(err) if server.remote => match resolve_vault_unsynced(server, &args) {
            Ok(vault) => Err(anyhow!(remote_error_message(&err, &vault.path))),
            Err(_) => Err(err),
        },
        result => result,
    }
}

fn dispatch(server: &McpServer, name: &str, args: &Args<'_>) -> Result<Value> {
    match name {
        "list_vaults" => handle_list_vaults(server),
        "search_notes" => handle_search_notes(server, args),
        "read_note" => handle_read_note(server, args),
        "list_notes" => handle_list_notes(server, args),
        "create_note" => handle_create_note(server, args),
        "append_note" => handle_append_note(server, args),
        "replace_note_text" => handle_replace_note_text(server, args),
        "write_note" => handle_write_note(server, args),
        "update_frontmatter" => handle_update_frontmatter(server, args),
        "delete_note" => handle_delete_note(server, args),
        "move_note" => handle_move_note(server, args),
        "daily_note" => handle_daily_note(server, args),
        "get_backlinks" => handle_get_backlinks(server, args),
        "get_outgoing_links" => handle_get_outgoing_links(server, args),
        "get_local_graph" => handle_get_local_graph(server, args),
        "list_tags" => handle_list_tags(server, args),
        "find_by_tag" => handle_find_by_tag(server, args),
        "list_tasks" => handle_list_tasks(server, args),
        "toggle_task" => handle_toggle_task(server, args),
        "find_orphans" => handle_find_orphans(server, args),
        "reindex_vault" => handle_reindex_vault(server, args),
        other => bail!("Unknown MCP tool: {other}"),
    }
}

fn handle_list_vaults(server: &McpServer) -> Result<Value> {
    let active_id = server.default_vault.as_ref().map(|v| v.id.as_str());
    let vaults = server.storage.vault_summaries(&server.cfg, active_id)?;
    Ok(json!({ "vaults": vaults }))
}

fn handle_search_notes(server: &McpServer, args: &Args<'_>) -> Result<Value> {
    let vault = resolve_vault(server, args)?;
    let query = args.required_str("query")?;
    let limit = args.optional_usize("limit")?.unwrap_or(20);
    let page = server.storage.search_notes_page(&vault.id, &query, limit)?;
    let returned = page.hits.len();
    Ok(json!({
        "query": query,
        "limit": page.limit,
        "count": returned,
        "returned": returned,
        "has_more": page.has_more,
        "next_cursor": Value::Null,
        "results": page.hits,
    }))
}

fn handle_read_note(server: &McpServer, args: &Args<'_>) -> Result<Value> {
    let vault = resolve_vault(server, args)?;
    let note = args.required_str("note")?;
    if let Some(requested_fields) = args.optional_str_array("fields")? {
        return read_note_projected(server, &vault, &note, &requested_fields);
    }
    let compact = args.optional_bool("compact")?.unwrap_or(true);
    if compact {
        let content = server.storage.load_note_content(&vault, &note)?;
        let counts = server
            .storage
            .note_omitted_counts(&vault.id, &content.rel_path)?;
        let frontmatter_keys: Vec<String> = server
            .storage
            .get_note_summary(&vault.id, &content.rel_path)?
            .map(|s| s.frontmatter.keys().cloned().collect())
            .unwrap_or_default();
        let mut payload = json!({
            "rel_path": content.rel_path,
            "title": content.title,
            "raw_markdown": content.raw_markdown,
            "mtime_ms": content.mtime_ms,
            "omitted": mcp_read_note_omitted(counts, &frontmatter_keys),
            "hint": mcp_read_note_hint(&content.rel_path),
        });
        push_warnings(&mut payload, frontmatter_warning(&content.raw_markdown));
        return Ok(payload);
    }
    let detail = note_detail(server, &vault, &note)?;
    let mut payload = json!({
        "rel_path": detail.summary.rel_path,
        "title": detail.summary.title,
        "folder": detail.summary.folder,
        "frontmatter": detail.summary.frontmatter,
        "tags": detail.summary.tags,
        "aliases": detail.summary.aliases,
        "word_count": detail.summary.word_count,
        "size_bytes": detail.summary.size_bytes,
        "is_bookmarked": detail.summary.is_bookmarked,
        "mtime_ms": detail.summary.mtime_ms,
        "raw_markdown": detail.raw_markdown,
        "headings": detail.parsed.headings,
        "tasks": detail.parsed.tasks,
        "md_links": detail.parsed.md_links,
        "images": detail.images,
        "backlinks": detail.backlinks,
        "outgoing_links": detail.outgoing_links,
    });
    push_warnings(&mut payload, frontmatter_warning(&detail.raw_markdown));
    Ok(payload)
}

fn page_limit(args: &Args<'_>) -> Result<usize> {
    args.bounded_usize("limit", 50, 1, 500)
        .map_err(|_| anyhow!("Invalid 'limit': expected an integer from 1 to 500"))
}

fn page_cursor(args: &Args<'_>) -> Result<Option<String>> {
    args.optional_text("cursor")
        .map_err(|_| anyhow!("Invalid 'cursor': expected a string"))
}

fn handle_list_notes(server: &McpServer, args: &Args<'_>) -> Result<Value> {
    let vault = resolve_vault(server, args)?;
    let folder = args.optional_text("folder")?;
    let limit = page_limit(args)?;
    let cursor = page_cursor(args)?;
    let page = server.storage.list_notes_page(
        &vault.id,
        folder.as_deref(),
        cursor.as_deref(),
        Some(limit),
    )?;
    let returned = page.items.len();
    Ok(json!({
        "count": returned,
        "returned": returned,
        "total": page.total,
        "has_more": page.has_more,
        "next_cursor": page.next_cursor,
        "notes": page.items,
    }))
}

fn handle_create_note(server: &McpServer, args: &Args<'_>) -> Result<Value> {
    let vault = resolve_vault(server, args)?;
    let title = args.required_str("title")?;
    let folder = args.optional_text("folder")?;
    let content = args.optional_text("content")?;
    let tags = args.optional_str_array("tags")?.unwrap_or_default();
    let _write_lock = vault_write_lock()?;
    let (rel_path, _) = create_note(
        &vault.path,
        &title,
        folder.as_deref(),
        content.as_deref(),
        &tags,
    )?;
    let payload = json!({ "created": true, "rel_path": rel_path });
    Ok(saved(server, &vault, &rel_path, payload))
}

fn handle_append_note(server: &McpServer, args: &Args<'_>) -> Result<Value> {
    let vault = resolve_vault(server, args)?;
    let note = args.required_str("note")?;
    let text = args
        .optional_text("text")?
        .filter(|text| !text.is_empty())
        .ok_or_else(|| anyhow!("Missing required string argument 'text'"))?;
    let heading = args.optional_text("heading")?;
    let _write_lock = vault_write_lock()?;
    let rel_path = server.storage.resolve_note_path(&vault.id, &note)?;
    let abs = safe_vault_path(&vault.path, &rel_path)?;
    match heading.as_deref() {
        Some(h) => append_to_note_under_heading(&abs, &text, h)?,
        None => append_to_note(&abs, &text)?,
    }
    let payload = json!({ "appended": true, "rel_path": rel_path });
    Ok(saved(server, &vault, &rel_path, payload))
}

fn handle_replace_note_text(server: &McpServer, args: &Args<'_>) -> Result<Value> {
    let vault = resolve_vault(server, args)?;
    let note = args.required_str("note")?;
    let find = args
        .optional_text("find")?
        .ok_or_else(|| anyhow!("Missing required string argument 'find'"))?;
    let replace = args
        .optional_text("replace")?
        .ok_or_else(|| anyhow!("Missing required string argument 'replace'"))?;
    let if_mtime = args.optional_i64("if_mtime")?;
    let _write_lock = vault_write_lock()?;
    let rel_path = server.storage.resolve_note_path(&vault.id, &note)?;
    check_note_mtime(
        &safe_vault_path(&vault.path, &rel_path)?,
        &rel_path,
        if_mtime,
    )?;
    Ok(serde_json::to_value(
        server
            .storage
            .replace_note_text(&vault, &rel_path, &find, &replace)?,
    )?)
}

fn handle_write_note(server: &McpServer, args: &Args<'_>) -> Result<Value> {
    let vault = resolve_vault(server, args)?;
    let note = args.required_str("note")?;
    let content = args
        .optional_text("content")?
        .ok_or_else(|| anyhow!("Missing required string argument 'content'"))?;
    if args.optional_bool("overwrite")? != Some(true) {
        bail!("write_note replaces an existing note and requires overwrite: true (create_note makes a new note)");
    }
    let if_mtime = args.optional_i64("if_mtime")?;
    let _write_lock = vault_write_lock()?;
    let rel_path = server.storage.resolve_note_path(&vault.id, &note)?;
    let (backup, mtime_ms) = overwrite_note(&vault.path, &rel_path, &content, if_mtime)?;
    let payload = json!({
        "written": true,
        "rel_path": rel_path,
        "mtime_ms": mtime_ms,
        "backup_path": normalize_rel_path(backup.strip_prefix(&vault.path).unwrap_or(&backup)),
    });
    Ok(saved(server, &vault, &rel_path, payload))
}

fn handle_update_frontmatter(server: &McpServer, args: &Args<'_>) -> Result<Value> {
    let vault = resolve_vault(server, args)?;
    let note = args.required_str("note")?;
    let properties = args
        .get("properties")
        .and_then(Value::as_object)
        .ok_or_else(|| anyhow!("Missing object argument 'properties'"))?;
    let mut map = BTreeMap::new();
    for (k, v) in properties {
        map.insert(k.clone(), v.clone());
    }
    let if_mtime = args.optional_i64("if_mtime")?;
    let _write_lock = vault_write_lock()?;
    let rel_path = server.storage.resolve_note_path(&vault.id, &note)?;
    let abs = safe_vault_path(&vault.path, &rel_path)?;
    check_note_mtime(&abs, &rel_path, if_mtime)?;
    update_note_frontmatter(&abs, &map)?;
    let payload = json!({
        "updated": true,
        "rel_path": rel_path,
        "keys": map.keys().collect::<Vec<_>>(),
    });
    Ok(saved(server, &vault, &rel_path, payload))
}

fn handle_delete_note(server: &McpServer, args: &Args<'_>) -> Result<Value> {
    args.required_true("confirm").map_err(|_| {
        anyhow!("Deletion requires confirm: true (moves the note safely to .trash/)")
    })?;
    let vault = resolve_vault(server, args)?;
    let note = args.required_str("note")?;
    let _write_lock = vault_write_lock()?;
    let rel_path = server.storage.resolve_note_path(&vault.id, &note)?;
    let trashed = move_note_to_trash(&vault.path, &rel_path)?;
    let trash_path = match trashed.strip_prefix(&vault.path) {
        Ok(rel) if server.remote => normalize_rel_path(rel),
        _ => trashed.to_string_lossy().into_owned(),
    };
    let payload = json!({
        "deleted": true,
        "rel_path": rel_path,
        "trash_path": trash_path,
    });
    Ok(saved(server, &vault, &rel_path, payload))
}

fn handle_move_note(server: &McpServer, args: &Args<'_>) -> Result<Value> {
    let src = args.required_str("src")?;
    let dst = args.required_text("dst")?;
    let vault = resolve_vault(server, args)?;
    let _write_lock = vault_write_lock()?;
    let moved = server.storage.move_note_with_links(&vault, &src, &dst)?;
    Ok(serde_json::to_value(moved)?)
}

fn handle_daily_note(server: &McpServer, args: &Args<'_>) -> Result<Value> {
    let vault = resolve_vault(server, args)?;
    let date = args.optional_text("date")?;
    let append = args.optional_text("append")?;
    let _write_lock = vault_write_lock()?;
    let (rel_path, abs, created) = ensure_daily_note(&vault, date.as_deref())?;
    let raw_bytes = if let Some(txt) = append.as_deref().filter(|s| !s.trim().is_empty()) {
        append_to_note(&abs, txt)?;
        None
    } else {
        Some(fs::read(&abs)?)
    };
    let index_warning = server
        .storage
        .index_saved(&vault, std::slice::from_ref(&rel_path));
    let Some(raw_bytes) = raw_bytes else {
        let mut payload = json!({
            "rel_path": rel_path,
            "created": created,
            "appended": true,
            "hint": mcp_read_note_hint(&rel_path),
        });
        push_warnings(&mut payload, index_warning);
        return Ok(payload);
    };
    let counts = if index_warning.is_none() {
        server
            .storage
            .note_omitted_counts(&vault.id, &rel_path)
            .ok()
    } else {
        None
    };
    let raw_markdown = String::from_utf8(raw_bytes)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    let yaml_warning = frontmatter_warning(&raw_markdown);
    let mut payload = json!({
        "rel_path": rel_path,
        "created": created,
        "raw_markdown": raw_markdown,
        "omitted": mcp_omitted(
            counts,
            &["title", "mtime_ms", "folder", "frontmatter", "word_count"],
        ),
        "hint": mcp_read_note_hint(&rel_path),
    });
    push_warnings(&mut payload, index_warning);
    push_warnings(&mut payload, yaml_warning);
    Ok(payload)
}

fn handle_get_backlinks(server: &McpServer, args: &Args<'_>) -> Result<Value> {
    let vault = resolve_vault(server, args)?;
    let note = args.required_str("note")?;
    let rel_path = server.storage.resolve_note_path(&vault.id, &note)?;
    let backlinks = server.storage.get_backlinks(&vault.id, &rel_path)?;
    Ok(json!({ "note": rel_path, "count": backlinks.len(), "backlinks": backlinks }))
}

fn handle_get_outgoing_links(server: &McpServer, args: &Args<'_>) -> Result<Value> {
    let vault = resolve_vault(server, args)?;
    let note = args.required_str("note")?;
    let rel_path = server.storage.resolve_note_path(&vault.id, &note)?;
    let links = server.storage.get_outgoing_links(&vault, &rel_path)?;
    Ok(json!({ "note": rel_path, "count": links.len(), "outgoing_links": links }))
}

fn handle_get_local_graph(server: &McpServer, args: &Args<'_>) -> Result<Value> {
    let vault = resolve_vault(server, args)?;
    let center = match args.optional_str("note")? {
        Some(n) => Some(server.storage.resolve_note_path(&vault.id, &n)?),
        None => None,
    };
    let depth = args.optional_usize("depth")?.unwrap_or(2);
    let graph = server.storage.get_graph(&vault, center.as_deref(), depth)?;
    Ok(serde_json::to_value(graph)?)
}

fn handle_list_tags(server: &McpServer, args: &Args<'_>) -> Result<Value> {
    let vault = resolve_vault(server, args)?;
    let tags = server.storage.list_tags(&vault.id)?;
    Ok(json!({ "count": tags.len(), "tags": tags }))
}

fn handle_find_by_tag(server: &McpServer, args: &Args<'_>) -> Result<Value> {
    let vault = resolve_vault(server, args)?;
    let tag = args.required_str("tag")?;
    let notes = server.storage.find_by_tag(&vault.id, &tag)?;
    Ok(json!({
        "tag": tag.trim_start_matches('#'),
        "count": notes.len(),
        "notes": notes,
    }))
}

fn handle_list_tasks(server: &McpServer, args: &Args<'_>) -> Result<Value> {
    let vault = resolve_vault(server, args)?;
    let filter = match args.optional_text("status")? {
        None => TaskFilter::All,
        Some(s) => match s.to_ascii_lowercase().as_str() {
            "all" => TaskFilter::All,
            "open" => TaskFilter::Open,
            "done" => TaskFilter::Done,
            _ => bail!("Invalid 'status': expected all, open or done"),
        },
    };
    let note_path = match args.optional_str("note")? {
        Some(n) => Some(server.storage.resolve_note_path(&vault.id, &n)?),
        None => None,
    };
    let limit = page_limit(args)?;
    let cursor = page_cursor(args)?;
    let page = server.storage.list_tasks_page(
        &vault.id,
        filter,
        note_path.as_deref(),
        cursor.as_deref(),
        Some(limit),
    )?;
    let returned = page.items.len();
    Ok(json!({
        "count": returned,
        "returned": returned,
        "total": page.total,
        "has_more": page.has_more,
        "next_cursor": page.next_cursor,
        "tasks": page.items,
    }))
}

fn handle_toggle_task(server: &McpServer, args: &Args<'_>) -> Result<Value> {
    let vault = resolve_vault(server, args)?;
    let note = args.required_str("note")?;
    let line = args
        .optional_usize("line")?
        .ok_or_else(|| anyhow!("Missing integer argument 'line' (1-based line number)"))?;
    let expected_text = args.optional_text("expected_text")?;
    let expected_checked = args.optional_bool("expected_checked")?;
    let expected_mtime_ms = args.optional_i64("expected_mtime_ms")?;
    let _write_lock = vault_write_lock()?;
    let rel_path = server.storage.resolve_note_path(&vault.id, &note)?;
    let abs = safe_vault_path(&vault.path, &rel_path)?;
    if let Some(exp_mtime) = expected_mtime_ms {
        let (actual_mtime, _) = file_mtime_and_size(&abs);
        if actual_mtime != exp_mtime {
            bail!(
                "Task conflict: note '{rel_path}' modified externally (expected mtime_ms {exp_mtime}, found {actual_mtime})"
            );
        }
    }
    let checked =
        toggle_task_at_line_verified(&abs, line, expected_text.as_deref(), expected_checked)?;
    let payload = json!({ "rel_path": rel_path, "line": line, "checked": checked });
    Ok(saved(server, &vault, &rel_path, payload))
}

fn handle_find_orphans(server: &McpServer, args: &Args<'_>) -> Result<Value> {
    let vault = resolve_vault(server, args)?;
    let orphans = server.storage.find_orphans(&vault.id)?;
    Ok(json!({ "count": orphans.len(), "orphans": orphans }))
}

fn handle_reindex_vault(server: &McpServer, args: &Args<'_>) -> Result<Value> {
    let vault = resolve_vault_unsynced(server, args)?;
    let stats = server.storage.reindex_vault(&vault)?;
    Ok(serde_json::to_value(stats)?)
}

fn read_note_projected(
    server: &McpServer,
    vault: &VaultProfile,
    note: &str,
    requested_fields: &[String],
) -> Result<Value> {
    let rel_path = server.storage.resolve_note_path(&vault.id, note)?;
    let summary = server
        .storage
        .get_note_summary(&vault.id, &rel_path)?
        .ok_or_else(|| anyhow!("Note missing from index: {rel_path}"))?;

    let needs_detail = requested_fields.iter().any(|f| {
        matches!(
            f.as_str(),
            "raw_markdown" | "body" | "headings" | "md_links" | "images"
        )
    });
    let detail = if needs_detail {
        Some(note_detail(server, vault, &rel_path)?)
    } else {
        None
    };

    let mut obj = serde_json::Map::new();
    obj.insert("rel_path".into(), json!(summary.rel_path));
    obj.insert("title".into(), json!(summary.title));
    obj.insert("mtime_ms".into(), json!(summary.mtime_ms));

    let mut frontmatter_all = false;
    let mut frontmatter_subset = serde_json::Map::new();
    let mut saw_frontmatter_key = false;
    let mut missing_fields: Vec<String> = Vec::new();

    for field in requested_fields {
        match field.as_str() {
            "rel_path" | "title" | "mtime_ms" => {}
            "folder" => {
                obj.insert("folder".into(), json!(summary.folder));
            }
            "frontmatter" => {
                frontmatter_all = true;
            }
            f if f.starts_with("frontmatter.") => {
                let key_path = &f["frontmatter.".len()..];
                saw_frontmatter_key = true;
                if let Some(val) = lookup_frontmatter_key(&summary.frontmatter, key_path) {
                    frontmatter_subset.insert(key_path.to_string(), val.clone());
                } else if !missing_fields.iter().any(|m| m == f) {
                    missing_fields.push(f.to_string());
                }
            }
            "tags" => {
                obj.insert("tags".into(), json!(summary.tags));
            }
            "aliases" => {
                obj.insert("aliases".into(), json!(summary.aliases));
            }
            "word_count" => {
                obj.insert("word_count".into(), json!(summary.word_count));
            }
            "size_bytes" => {
                obj.insert("size_bytes".into(), json!(summary.size_bytes));
            }
            "is_bookmarked" => {
                obj.insert("is_bookmarked".into(), json!(summary.is_bookmarked));
            }
            "tasks" => {
                let tasks = if let Some(ref d) = detail {
                    json!(d.parsed.tasks)
                } else {
                    let page = server.storage.list_tasks_page(
                        &vault.id,
                        TaskFilter::All,
                        Some(&rel_path),
                        None,
                        None,
                    )?;
                    json!(page.items)
                };
                obj.insert("tasks".into(), tasks);
            }
            "backlinks" => {
                let backlinks = if let Some(ref d) = detail {
                    json!(d.backlinks)
                } else {
                    json!(server.storage.get_backlinks(&vault.id, &rel_path)?)
                };
                obj.insert("backlinks".into(), backlinks);
            }
            "outgoing_links" => {
                let outgoing = if let Some(ref d) = detail {
                    json!(d.outgoing_links)
                } else {
                    json!(server.storage.get_outgoing_links(vault, &rel_path)?)
                };
                obj.insert("outgoing_links".into(), outgoing);
            }
            "headings" => {
                let d = detail.as_ref().ok_or_else(|| {
                    anyhow!("Note detail unavailable for projected field 'headings'")
                })?;
                obj.insert("headings".into(), json!(d.parsed.headings));
            }
            "md_links" => {
                let d = detail.as_ref().ok_or_else(|| {
                    anyhow!("Note detail unavailable for projected field 'md_links'")
                })?;
                obj.insert("md_links".into(), json!(d.parsed.md_links));
            }
            "images" => {
                let d = detail.as_ref().ok_or_else(|| {
                    anyhow!("Note detail unavailable for projected field 'images'")
                })?;
                obj.insert("images".into(), json!(d.images));
            }
            "raw_markdown" => {
                let d = detail.as_ref().ok_or_else(|| {
                    anyhow!("Note detail unavailable for projected field 'raw_markdown'")
                })?;
                obj.insert("raw_markdown".into(), json!(d.raw_markdown));
            }
            "body" => {
                let d = detail
                    .as_ref()
                    .ok_or_else(|| anyhow!("Note detail unavailable for projected field 'body'"))?;
                obj.insert("body".into(), json!(d.parsed.body_markdown));
            }
            other => {
                if !missing_fields.iter().any(|m| m == other) {
                    missing_fields.push(other.to_string());
                }
            }
        }
    }

    if frontmatter_all {
        obj.insert("frontmatter".into(), json!(summary.frontmatter));
    } else if saw_frontmatter_key {
        obj.insert("frontmatter".into(), Value::Object(frontmatter_subset));
    }
    if !missing_fields.is_empty() {
        obj.insert("missing_fields".into(), json!(missing_fields));
    }

    // Without the loaded note, only its file is read to check the frontmatter.
    let yaml_warning = match &detail {
        Some(d) => frontmatter_warning(&d.raw_markdown),
        None => fs::read_to_string(safe_vault_path(&vault.path, &rel_path)?)
            .ok()
            .and_then(|raw| frontmatter_warning(&raw)),
    };
    let mut payload = Value::Object(obj);
    push_warnings(&mut payload, yaml_warning);
    Ok(payload)
}

fn lookup_frontmatter_key<'a>(
    fm: &'a BTreeMap<String, Value>,
    key_path: &str,
) -> Option<&'a Value> {
    if key_path.is_empty() {
        return None;
    }
    if let Some(direct) = fm.get(key_path) {
        return Some(direct);
    }
    let mut segments = key_path.split('.');
    let first = segments.next()?;
    let mut cur = fm.get(first)?;
    for seg in segments {
        cur = cur.as_object()?.get(seg)?;
    }
    Some(cur)
}

fn mcp_read_note_hint(rel_path: &str) -> String {
    format!(
        "read_note {}",
        json!({ "note": rel_path, "compact": false })
    )
}

fn mcp_read_note_omitted(counts: NoteOmittedCounts, frontmatter_keys: &[String]) -> Value {
    json!({
        "backlinks": counts.backlinks,
        "outgoing_links": counts.outgoing_links,
        "tags": counts.tags,
        "aliases": counts.aliases,
        "headings": counts.headings,
        "tasks": counts.tasks,
        "images": Value::Null,
        "frontmatter_keys": frontmatter_keys,
        "fields": ["folder", "word_count", "size_bytes", "is_bookmarked", "md_links"],
    })
}

fn mcp_omitted(counts: Option<NoteOmittedCounts>, fields: &[&str]) -> Value {
    match counts {
        Some(c) => json!({
            "backlinks": c.backlinks,
            "outgoing_links": c.outgoing_links,
            "tags": c.tags,
            "aliases": c.aliases,
            "headings": c.headings,
            "tasks": c.tasks,
            "fields": fields,
        }),
        None => json!({
            "backlinks": Value::Null,
            "outgoing_links": Value::Null,
            "tags": Value::Null,
            "aliases": Value::Null,
            "headings": Value::Null,
            "tasks": Value::Null,
            "fields": fields,
        }),
    }
}
