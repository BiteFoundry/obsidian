//! Note CRUD and Daily Note CLI handlers.

use std::path::Path;

use anyhow::Result;
use bitefoundry_runtime::cli::{read_required_text_input, read_text_input};
use bitefoundry_theme::TerminalColorTier;
use bitefoundry_tui_chrome::{print_lines_with_pager, IconSet};
use serde_json::json;

use super::NotesCmd;
use crate::{
    config::{self, AppConfig},
    models::{CodedError, NoteContent, NoteDetail, NoteOmittedCounts, SilentExitError},
    safe_text::{sanitize_terminal_inline, sanitize_terminal_text},
    storage::Storage,
    tui,
    ui::{note_view, theme::Theme},
    vault::{
        fs::{
            append_to_note, append_to_note_under_heading, create_note, ensure_daily_note,
            move_note_to_trash, safe_vault_path, vault_write_lock,
        },
        resolve_active_vault,
    },
};

fn resolve_print_theme_and_tier(
    cfg: &AppConfig,
    theme_override: Option<&str>,
) -> (Theme, TerminalColorTier) {
    let theme = Theme::resolve_theme(
        cfg.theme,
        cfg.theme_name.as_deref(),
        theme_override,
        &config::config_dir(),
    );
    let tier = if theme.no_color {
        TerminalColorTier::NoColor
    } else {
        bitefoundry_theme::detect_terminal_tier()
    };
    (theme, tier)
}

fn detect_print_width() -> usize {
    ratatui::crossterm::terminal::size()
        .map(|(w, _)| usize::from(w))
        .unwrap_or(100)
        .clamp(40, 120)
}

fn print_styled_note(
    detail: &NoteDetail,
    cfg: &AppConfig,
    theme_override: Option<&str>,
    no_nerd_fonts: bool,
    use_pager: bool,
) -> Result<()> {
    let (theme, tier) = resolve_print_theme_and_tier(cfg, theme_override);
    let icons = IconSet::resolve(no_nerd_fonts);
    let width = detect_print_width();
    let lines = note_view::render_note_print_lines(detail, &theme, icons, width);
    print_lines_with_pager(&lines, tier, use_pager)?;
    Ok(())
}

fn cli_compact_note_json(
    content: &NoteContent,
    counts: NoteOmittedCounts,
    vault_spec: Option<&str>,
) -> serde_json::Value {
    let hint = match vault_spec {
        Some(spec) => format!(
            "bitefoundry-obsidian --vault {:?} notes read {:?} --json --full",
            spec, content.rel_path
        ),
        None => format!(
            "bitefoundry-obsidian notes read {:?} --json --full",
            content.rel_path
        ),
    };
    json!({
        "rel_path": content.rel_path,
        "title": content.title,
        "raw_markdown": content.raw_markdown,
        "mtime_ms": content.mtime_ms,
        "omitted": {
            "backlinks": counts.backlinks,
            "outgoing_links": counts.outgoing_links,
            "images": serde_json::Value::Null,
            "fields": ["summary", "parsed"],
        },
        "hint": hint,
    })
}

pub(super) fn handle_notes(
    cfg: &AppConfig,
    vault_spec: Option<&str>,
    as_json: bool,
    theme_override: Option<&str>,
    no_nerd_fonts: bool,
    action: NotesCmd,
) -> Result<()> {
    let vault = resolve_active_vault(cfg, vault_spec)?;
    let storage = Storage::open_default()?;
    // Create resolves no existing note; it indexes only the new file via `sync_paths` below.
    if !matches!(action, NotesCmd::Create { .. }) {
        storage.sync_vault(&vault)?;
    }

    match action {
        NotesCmd::List {
            folder,
            limit,
            cursor,
            all,
        } => {
            let effective_limit = if all {
                None
            } else if let Some(lim) = limit {
                Some(lim as usize)
            } else if as_json {
                Some(50)
            } else {
                None
            };
            let page = storage.list_notes_page(
                &vault.id,
                folder.as_deref(),
                cursor.as_deref(),
                effective_limit,
            )?;
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "notes": page.items,
                        "returned": page.items.len(),
                        "total": page.total,
                        "has_more": page.has_more,
                        "next_cursor": page.next_cursor,
                    }))?
                );
            } else {
                for n in &page.items {
                    let bm = if n.is_bookmarked { "★ " } else { "  " };
                    println!(
                        "{bm}{:<42} {:>4}w  ←{} →{}",
                        sanitize_terminal_inline(&n.rel_path),
                        n.word_count,
                        n.backlink_count,
                        n.outgoing_count
                    );
                }
                if let Some(next_cursor) = page.next_cursor.as_deref().filter(|_| page.has_more) {
                    eprintln!(
                        "More results available. Continue with --cursor {:?}",
                        sanitize_terminal_inline(next_cursor)
                    );
                }
            }
            Ok(())
        }
        NotesCmd::Read {
            note,
            compact: _,
            full,
            print,
            pager,
        } => {
            if !as_json {
                if print || pager {
                    let detail = storage.load_note_detail(&vault, &note)?;
                    print_styled_note(&detail, cfg, theme_override, no_nerd_fonts, pager)?;
                } else {
                    let raw = storage.load_note_content(&vault, &note)?.raw_markdown;
                    print!("{}", sanitize_terminal_text(&raw));
                }
            } else if full {
                let detail = storage.load_note_detail(&vault, &note)?;
                println!("{}", serde_json::to_string_pretty(&detail)?);
            } else {
                let content = storage.load_note_content(&vault, &note)?;
                let counts = storage.note_omitted_counts(&vault.id, &content.rel_path)?;
                let payload = cli_compact_note_json(&content, counts, vault_spec);
                println!("{}", serde_json::to_string_pretty(&payload)?);
            }
            Ok(())
        }
        NotesCmd::Create {
            title,
            folder,
            content,
            content_file,
            tags,
        } => {
            // `--content -` reads stdin like `--content-file -` (clap refuses both options).
            let content = match content.as_deref() {
                Some("-") => read_text_input(None, Some(Path::new("-")))?,
                inline => read_text_input(inline, content_file.as_deref())?,
            };
            let tag_vec: Vec<String> = tags
                .unwrap_or_default()
                .split([',', ' '])
                .map(|s| s.trim().trim_start_matches('#').to_string())
                .filter(|s| !s.is_empty())
                .collect();
            let _write_lock = vault_write_lock()?;
            let (rel_path, _) = create_note(
                &vault.path,
                &title,
                folder.as_deref(),
                content.as_deref(),
                &tag_vec,
            )?;
            storage.sync_paths(&vault, std::slice::from_ref(&rel_path), &[])?;
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &json!({ "created": true, "rel_path": rel_path })
                    )?
                );
            } else {
                println!("Created {}", sanitize_terminal_inline(&rel_path));
            }
            Ok(())
        }
        NotesCmd::Append {
            note,
            text,
            text_file,
            heading,
        } => {
            let text =
                read_required_text_input(text.as_deref(), text_file.as_deref(), "Text to append")?;
            if text.is_empty() {
                return Err(CodedError::new(
                    "invalid_argument",
                    "Text to append must not be empty",
                )
                .into());
            }
            let _write_lock = vault_write_lock()?;
            let rel_path = storage.resolve_note_path(&vault.id, &note)?;
            let abs = safe_vault_path(&vault.path, &rel_path)?;
            match heading.as_deref() {
                Some(h) => append_to_note_under_heading(&abs, &text, h)?,
                None => append_to_note(&abs, &text)?,
            }
            storage.sync_paths(&vault, std::slice::from_ref(&rel_path), &[])?;
            if as_json {
                let mut out = json!({ "appended": true, "rel_path": rel_path });
                if let Some(h) = heading {
                    out["heading"] = json!(h);
                }
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                println!("Appended to {}", sanitize_terminal_inline(&rel_path));
            }
            Ok(())
        }
        NotesCmd::Replace {
            note,
            find,
            find_file,
            replace,
            replace_file,
        } => {
            let stdin = Some(Path::new("-"));
            if find_file.as_deref() == stdin && replace_file.as_deref() == stdin {
                return Err(CodedError::new(
                    "invalid_argument",
                    "--find-file - and --replace-file - cannot both read stdin",
                )
                .into());
            }
            let find = read_required_text_input(find.as_deref(), find_file.as_deref(), "--find")?;
            let replace =
                read_required_text_input(replace.as_deref(), replace_file.as_deref(), "--replace")?;
            let _write_lock = vault_write_lock()?;
            let result = storage.replace_note_text(&vault, &note, &find, &replace)?;
            for warning in &result.warnings {
                eprintln!("Warning: {}", sanitize_terminal_inline(warning));
            }
            if as_json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else if result.replaced {
                println!(
                    "Replaced one match in {}",
                    sanitize_terminal_inline(&result.rel_path)
                );
            } else {
                println!(
                    "Found {} matches in {}. A replacement requires one match.",
                    result.matches,
                    sanitize_terminal_inline(&result.rel_path)
                );
            }
            if !result.replaced {
                return Err(SilentExitError::new(format!(
                    "Found {} matches in {}. A replacement requires one match.",
                    result.matches, result.rel_path
                ))
                .into());
            }
            Ok(())
        }
        NotesCmd::Edit { note } => {
            let rel_path = storage.resolve_note_path(&vault.id, &note)?;
            let abs = safe_vault_path(&vault.path, &rel_path)?;
            tui::launch_external_editor(&abs)?;
            let stats = storage
                .sync_paths(&vault, std::slice::from_ref(&rel_path), &[])?
                .stats;
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &json!({ "edited": true, "rel_path": rel_path, "stats": stats })
                    )?
                );
            } else {
                println!(
                    "Edited and reindexed {}",
                    sanitize_terminal_inline(&rel_path)
                );
            }
            Ok(())
        }
        NotesCmd::Move { src, dst } => {
            let _write_lock = vault_write_lock()?;
            let moved = storage.move_note_with_links(&vault, &src, &dst)?;
            for warning in &moved.warnings {
                eprintln!("Warning: {}", sanitize_terminal_inline(warning));
            }
            if as_json {
                let payload = serde_json::to_value(&moved)?;
                println!("{}", serde_json::to_string_pretty(&payload)?);
            } else {
                println!(
                    "Moved {} -> {} (updated links in {} note(s))",
                    sanitize_terminal_inline(&moved.from),
                    sanitize_terminal_inline(&moved.to),
                    moved.updated_links_in_notes
                );
            }
            Ok(())
        }
        NotesCmd::Delete { note, yes } => {
            if !yes {
                return Err(CodedError::new(
                    "confirmation_required",
                    "Refusing to trash note without --yes",
                )
                .into());
            }
            let _write_lock = vault_write_lock()?;
            let rel_path = storage.resolve_note_path(&vault.id, &note)?;
            let trashed = move_note_to_trash(&vault.path, &rel_path)?;
            storage.sync_paths(&vault, std::slice::from_ref(&rel_path), &[])?;
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &json!({ "deleted": true, "rel_path": rel_path, "trash_path": trashed })
                    )?
                );
            } else {
                let trashed_str = trashed.display().to_string();
                println!(
                    "Moved {} -> {}",
                    sanitize_terminal_inline(&rel_path),
                    sanitize_terminal_inline(&trashed_str)
                );
            }
            Ok(())
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_daily(
    cfg: &AppConfig,
    vault_spec: Option<&str>,
    as_json: bool,
    theme_override: Option<&str>,
    no_nerd_fonts: bool,
    date: Option<String>,
    append: Option<String>,
    full: bool,
    print: bool,
    pager: bool,
) -> Result<()> {
    let vault = resolve_active_vault(cfg, vault_spec)?;
    let storage = Storage::open_default()?;
    let write_lock = vault_write_lock()?;
    let (rel_path, abs, created) = ensure_daily_note(&vault, date.as_deref())?;
    let mut appended = false;
    if let Some(txt) = append.as_deref().filter(|s| !s.trim().is_empty()) {
        append_to_note(&abs, txt)?;
        appended = true;
    }
    if as_json && appended && !full {
        storage.sync_paths(&vault, std::slice::from_ref(&rel_path), &[])?;
    } else {
        storage.sync_vault(&vault)?;
    }
    if as_json {
        if appended && !full {
            drop(write_lock);
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "rel_path": rel_path,
                    "created": created,
                    "appended": true,
                }))?
            );
        } else {
            let note_val = if full {
                let detail = storage.load_note_detail(&vault, &rel_path)?;
                drop(write_lock);
                serde_json::to_value(&detail)?
            } else {
                let content = storage.load_note_content(&vault, &rel_path)?;
                let counts = storage.note_omitted_counts(&vault.id, &content.rel_path)?;
                drop(write_lock);
                cli_compact_note_json(&content, counts, vault_spec)
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "rel_path": rel_path,
                    "created": created,
                    "note": note_val,
                }))?
            );
        }
    } else if print || pager {
        let detail = storage.load_note_detail(&vault, &rel_path)?;
        drop(write_lock);
        print_styled_note(&detail, cfg, theme_override, no_nerd_fonts, pager)?;
    } else {
        let content = storage.load_note_content(&vault, &rel_path)?;
        drop(write_lock);
        println!("{}", sanitize_terminal_text(&content.raw_markdown));
    }
    Ok(())
}
