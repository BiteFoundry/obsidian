use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{bail, Context, Result};
use bitefoundry_runtime::write_atomic_no_follow;
use chrono::Local;

use super::daily::{new_note_leaf, sanitize_note_filename};
use super::resolve::normalize_vault_rel_path;
use super::scan::{
    file_mtime_and_size, is_ignored_dir_name, is_markdown_file_path, new_note_path,
    safe_vault_path, title_from_rel_path,
};
use crate::{
    config::ensure_parent,
    models::CodedError,
    vault::{
        frontmatter,
        parser::{parse_single_task_line, upsert_frontmatter_in_markdown},
    },
};
/// Surgically toggles a task checkbox (`- [ ]` <-> `- [x]`) at the exact 1-based `line_no`.
/// Preserves existing line endings and writes atomically. Returns the new `checked` boolean.
pub fn toggle_task_at_line(abs_path: &Path, line_no: usize) -> Result<bool> {
    toggle_task_at_line_verified(abs_path, line_no, None, None)
}

/// Surgically toggles a task checkbox at `line_no` after verifying the current line on disk
/// matches optional `expected_text` and/or `expected_checked`. Refuses to mutate the file
/// when external edits shifted or altered the target line.
pub fn toggle_task_at_line_verified(
    abs_path: &Path,
    line_no: usize,
    expected_text: Option<&str>,
    expected_checked: Option<bool>,
) -> Result<bool> {
    if line_no == 0 {
        bail!("line_no must be >= 1");
    }
    let raw_bytes = fs::read(abs_path)
        .with_context(|| format!("Failed to read note: {}", abs_path.display()))?;
    let raw = String::from_utf8(raw_bytes)
        .with_context(|| format!("Failed to decode note as UTF-8: {}", abs_path.display()))?;

    let mut line_range: Option<(usize, usize)> = None;
    let mut total_lines = 0usize;
    let mut offset = 0usize;
    for seg in raw.split_inclusive('\n') {
        total_lines += 1;
        let content_len = seg
            .strip_suffix("\r\n")
            .or_else(|| seg.strip_suffix('\n'))
            .map_or(seg.len(), str::len);
        if total_lines == line_no {
            line_range = Some((offset, offset + content_len));
        }
        offset += seg.len();
    }
    let Some((line_start, line_end)) = line_range else {
        bail!(
            "Task conflict: line {} out of range (file has {} lines)",
            line_no,
            total_lines
        );
    };

    // Verify with the exact task-indexing parser so code fences/frontmatter are never mutated.
    let parsed = crate::vault::parser::parse_markdown("", "", &raw);
    let Some(indexed_task) = parsed.tasks.iter().find(|t| t.line_no == line_no) else {
        let preview = &raw[line_start..line_end];
        return Err(CodedError::new(
            "invalid_argument",
            format!("Line {line_no} does not contain a Markdown task checkbox: {preview}"),
        )
        .into());
    };

    let bom_offset = if line_no == 1 && raw[line_start..line_end].starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    let line_for_parse = &raw[line_start + bom_offset..line_end];
    let Some((was_checked, clean_text, raw_text)) = parse_single_task_line(line_for_parse) else {
        return Err(CodedError::new(
            "invalid_argument",
            format!("Line {line_no} does not contain a Markdown task checkbox: {line_for_parse}"),
        )
        .into());
    };
    if let Some(exp_text) = expected_text.map(str::trim) {
        if clean_text.trim() != exp_text
            && raw_text.trim() != exp_text
            && indexed_task.text.trim() != exp_text
        {
            return Err(CodedError::new(
                "conflict",
                format!(
                    "Task conflict at line {line_no}: expected '{exp_text}', found '{clean_text}' (file modified externally)"
                ),
            )
            .into());
        }
    }
    if let Some(exp_checked) = expected_checked {
        if was_checked != exp_checked {
            return Err(CodedError::new(
                "conflict",
                format!(
                    "Task conflict at line {line_no}: checkbox state changed externally (expected {}, found {})",
                    if exp_checked { "[x]" } else { "[ ]" },
                    if was_checked { "[x]" } else { "[ ]" }
                ),
            )
            .into());
        }
    }

    let (marker_rel_pos, new_byte, new_checked) = if let Some(pos) =
        find_checkbox_marker(line_for_parse, "[ ]")
    {
        (pos + 1, b'x', true)
    } else if let Some(pos) = find_checkbox_marker(line_for_parse, "[x]")
        .or_else(|| find_checkbox_marker(line_for_parse, "[X]"))
    {
        (pos + 1, b' ', false)
    } else {
        return Err(CodedError::new(
            "invalid_argument",
            format!("Line {line_no} does not contain a Markdown task checkbox: {line_for_parse}"),
        )
        .into());
    };

    let mut out_bytes = raw.into_bytes();
    out_bytes[line_start + bom_offset + marker_rel_pos] = new_byte;
    write_atomic_no_follow(abs_path, &out_bytes)?;
    Ok(new_checked)
}

fn find_checkbox_marker(line: &str, marker: &str) -> Option<usize> {
    let indent = line.chars().take_while(|&c| c == ' ' || c == '\t').count();
    let rest = &line[indent..];
    for prefix in ["- ", "* ", "+ "] {
        if let Some(after) = rest.strip_prefix(prefix) {
            if after.starts_with(marker) {
                return Some(indent + prefix.len());
            }
        }
    }
    None
}

/// Creates a new note safely (with optional YAML frontmatter and tags), returning its relative POSIX path.
pub fn create_note(
    vault_root: &Path,
    title: &str,
    folder: Option<&str>,
    content: Option<&str>,
    tags: &[String],
) -> Result<(String, PathBuf)> {
    // A title may name sub-folders (`Projects/Plan`); its last segment is the new file name,
    // where a backslash is a character, not a separator.
    let (title_dir, leaf) = title.trim().rsplit_once('/').unwrap_or(("", title.trim()));
    if leaf.trim().is_empty() {
        return Err(CodedError::new("invalid_argument", "Note title cannot be empty").into());
    }
    let mut name = new_note_leaf(&leaf.replace('\\', "_"));
    if !name.to_ascii_lowercase().ends_with(".md") {
        name.push_str(".md");
    }
    let folder = folder.unwrap_or_default().replace('\\', "/");
    let title_dir = sanitize_note_filename(title_dir);
    let rel_path = [folder.as_str(), title_dir.as_str(), name.as_str()]
        .into_iter()
        .map(|part| part.trim().trim_matches('/'))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    let abs_path = new_note_path(vault_root, &rel_path)?;
    let rel_path = super::scan::normalize_rel_path(abs_path.strip_prefix(vault_root)?);
    if abs_path.exists() {
        return Err(
            CodedError::new("already_exists", format!("Note already exists: {rel_path}")).into(),
        );
    }

    let today = Local::now().format("%Y-%m-%d").to_string();
    let display_title = title_from_rel_path(&rel_path);
    let clean_tags: Vec<String> = tags
        .iter()
        .map(|t| t.trim().trim_start_matches('#').to_string())
        .filter(|t| !t.is_empty())
        .collect();
    let rendered_tags = (!clean_tags.is_empty()).then(|| {
        serde_json::Value::Array(
            clean_tags
                .into_iter()
                .map(serde_json::Value::String)
                .collect(),
        )
    });
    let mut body = String::new();
    if let Some(c) = content {
        let bom_len = c.len() - c.trim_start_matches('\u{feff}').len();
        if frontmatter::markdown_body_offset(c) > bom_len {
            if let Some(tags_val) = rendered_tags {
                let existing = frontmatter::read_frontmatter_properties(c)?;
                if existing.contains_key("tags") {
                    return Err(CodedError::new(
                        "invalid_argument",
                        "Content frontmatter already defines tags; remove --tags or the frontmatter tags",
                    )
                    .into());
                }
                let mut updates = std::collections::BTreeMap::new();
                updates.insert("tags".to_string(), tags_val);
                body = upsert_frontmatter_in_markdown(c, &updates)?;
            } else {
                body.push_str(c);
            }
        } else {
            let trimmed = c.trim_start();
            body.push_str("---\n");
            body.push_str(&format!("created: {today}\n"));
            if let Some(tags_val) = rendered_tags {
                body.push_str(&format!("tags: {}\n", frontmatter::render(&tags_val)));
            }
            body.push_str("---\n\n");
            if !trimmed.starts_with("# ") {
                body.push_str(&format!("# {display_title}\n\n"));
            }
            body.push_str(c);
        }
    } else {
        body.push_str("---\n");
        body.push_str(&format!("created: {today}\n"));
        if let Some(tags_val) = rendered_tags {
            body.push_str(&format!("tags: {}\n", frontmatter::render(&tags_val)));
        }
        body.push_str("---\n\n");
        body.push_str(&format!("# {display_title}\n\n"));
    }

    if !body.ends_with('\n') {
        body.push('\n');
    }
    write_atomic_no_follow(&abs_path, body.as_bytes())?;
    Ok((rel_path, abs_path))
}

/// Appends text/line/task/callout cleanly to an existing note atomically.
pub fn append_to_note(abs_path: &Path, text: &str) -> Result<()> {
    let existing = fs::read_to_string(abs_path)
        .with_context(|| format!("Failed to read note: {}", abs_path.display()))?;
    let line_ending = if existing.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut updated = existing;
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push_str(line_ending);
    }
    let normalized_append = text.replace("\r\n", "\n").replace('\n', line_ending);
    updated.push_str(&normalized_append);
    if !updated.ends_with('\n') {
        updated.push_str(line_ending);
    }
    Ok(write_atomic_no_follow(abs_path, updated.as_bytes())?)
}

/// Appends text at the end of the section under `heading` (`Log` or `## Log`): after its last
/// non-blank line, before the next heading of the same or a higher level, or at the end of the file.
pub fn append_to_note_under_heading(abs_path: &Path, text: &str, heading: &str) -> Result<()> {
    let target = heading.trim().trim_start_matches('#').trim();
    if target.is_empty() {
        return Err(CodedError::new("invalid_argument", "Heading must not be empty").into());
    }
    let existing = fs::read_to_string(abs_path)
        .with_context(|| format!("Failed to read note: {}", abs_path.display()))?;
    let line_ending = if existing.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let headings = crate::vault::parser::parse_markdown("", "", &existing).headings;
    let matched = headings
        .iter()
        .position(|h| h.text.trim() == target)
        .or_else(|| {
            headings
                .iter()
                .position(|h| h.text.trim().eq_ignore_ascii_case(target))
        })
        .ok_or_else(|| CodedError::new("not_found", format!("Heading not found: '{target}'")))?;
    let lines: Vec<&str> = existing.split_inclusive('\n').collect();
    let heading_idx = headings[matched].line_no - 1;
    let mut insert_at = headings[matched + 1..]
        .iter()
        .find(|h| h.level <= headings[matched].level)
        .map_or(lines.len(), |h| h.line_no - 1);
    while insert_at > heading_idx + 1 && lines[insert_at - 1].trim().is_empty() {
        insert_at -= 1;
    }
    let offset: usize = lines[..insert_at].iter().map(|l| l.len()).sum();
    let mut block = String::new();
    if offset > 0 && !existing[..offset].ends_with('\n') {
        block.push_str(line_ending);
    }
    block.push_str(&text.replace("\r\n", "\n").replace('\n', line_ending));
    if !block.ends_with('\n') {
        block.push_str(line_ending);
    }
    let mut updated = existing;
    updated.insert_str(offset, &block);
    Ok(write_atomic_no_follow(abs_path, updated.as_bytes())?)
}

/// Exclusive write lock shared across CLI, TUI, HTTP, and MCP processes using the same data dir.
/// Acquire only at top-level write entry points; re-acquiring on the same thread deadlocks.
pub fn vault_write_lock() -> Result<fs::File> {
    let path = crate::config::data_dir().join("vault-write.lock");
    ensure_parent(&path)?;
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .with_context(|| format!("Failed to open note write lock: {}", path.display()))?;
    file.lock()
        .with_context(|| format!("Failed to lock note writes: {}", path.display()))?;
    Ok(file)
}

/// Replace a literal string when it occurs exactly once in the Markdown body.
pub(crate) fn replace_note_text(abs_path: &Path, find: &str, replace: &str) -> Result<usize> {
    let first_char_len = find
        .chars()
        .next()
        .ok_or_else(|| {
            anyhow::Error::from(CodedError::new(
                "invalid_argument",
                "Search text must contain at least one character",
            ))
        })?
        .len_utf8();
    let raw = fs::read_to_string(abs_path)
        .with_context(|| format!("Failed to read note: {}", abs_path.display()))?;
    let body_start = frontmatter::markdown_body_offset(&raw);
    let body = &raw[body_start..];
    let Some(first_match) = body.find(find) else {
        return Ok(0);
    };
    let matches = std::iter::successors(Some(first_match), |&index| {
        let next = index + first_char_len;
        body[next..].find(find).map(|offset| next + offset)
    })
    .count();
    if matches == 1 && find != replace {
        let start = body_start + first_match;
        let mut updated = raw.clone();
        updated.replace_range(start..start + find.len(), replace);
        if fs::read(abs_path)? != raw.as_bytes() {
            bail!("Note changed while replacing text: {}", abs_path.display());
        }
        write_atomic_no_follow(abs_path, updated.as_bytes())?;
    }
    Ok(matches)
}

/// Updates YAML frontmatter keys in a note file atomically.
pub fn update_note_frontmatter(
    abs_path: &Path,
    updates: &std::collections::BTreeMap<String, serde_json::Value>,
) -> Result<()> {
    let raw = fs::read_to_string(abs_path)
        .with_context(|| format!("Failed to read note: {}", abs_path.display()))?;
    let updated = upsert_frontmatter_in_markdown(&raw, updates)?;
    if updated != raw {
        if fs::read(abs_path)? != raw.as_bytes() {
            bail!(
                "Note changed while updating frontmatter: {}",
                abs_path.display()
            );
        }
        write_atomic_no_follow(abs_path, updated.as_bytes())?;
    }
    Ok(())
}

/// `.trash/` paths for `rel_path`: the same path, then `<stem>-<timestamp>`, then that name with
/// `-2`, `-3`, ... so that every trashed or backed-up version keeps its own file.
fn trash_candidates(vault_root: &Path, rel_path: &str) -> Result<impl Iterator<Item = PathBuf>> {
    let first = safe_vault_path(vault_root, &format!(".trash/{rel_path}"))?;
    let stem = first
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("note")
        .to_string();
    let ext = first
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("md")
        .to_string();
    let stamp = Local::now().format("%Y%m%d-%H%M%S").to_string();
    let base = first.clone();
    let stamped = (1u32..).map(move |n| {
        let counter = if n == 1 {
            String::new()
        } else {
            format!("-{n}")
        };
        base.with_file_name(format!("{stem}-{stamp}{counter}.{ext}"))
    });
    Ok(std::iter::once(first).chain(stamped))
}

/// Moves a note to `<vault>/.trash/` (never permanently unlinking user notes).
pub fn move_note_to_trash(vault_root: &Path, rel_path: &str) -> Result<PathBuf> {
    let src = safe_vault_path(vault_root, rel_path)?;
    if !src.is_file() {
        bail!("Note not found: {rel_path}");
    }
    let Some(dst) =
        trash_candidates(vault_root, rel_path)?.find(|path| fs::symlink_metadata(path).is_err())
    else {
        unreachable!("trash candidates never run out");
    };
    ensure_parent(&dst)?;
    fs::rename(&src, &dst)
        .with_context(|| format!("Failed to move {} to .trash/", src.display()))?;
    Ok(dst)
}

/// Refuses with a `conflict` error when `expected` (a `read_note` `mtime_ms`) is not the note's
/// current modification time.
pub fn check_note_mtime(abs_path: &Path, rel_path: &str, expected: Option<i64>) -> Result<()> {
    let Some(expected) = expected else {
        return Ok(());
    };
    let (actual, _) = file_mtime_and_size(abs_path);
    if actual != expected {
        return Err(CodedError::new(
            "conflict",
            format!(
                "Note '{rel_path}' changed since it was read (if_mtime {expected}, now {actual}). Read it again before writing."
            ),
        )
        .into());
    }
    Ok(())
}

/// Replaces the whole content of the existing note `rel_path`; the caller holds
/// [`vault_write_lock`]. A stale `if_mtime` is refused before anything is written. The current
/// bytes are copied to a new `.trash/` file before the atomic replace. Returns that backup's path
/// and the note's new `mtime_ms`.
pub fn overwrite_note(
    vault_root: &Path,
    rel_path: &str,
    content: &str,
    if_mtime: Option<i64>,
) -> Result<(PathBuf, i64)> {
    let abs_path = safe_vault_path(vault_root, rel_path)?;
    check_note_mtime(&abs_path, rel_path, if_mtime)?;
    let original = fs::read(&abs_path)
        .with_context(|| format!("Failed to read note: {}", abs_path.display()))?;
    let mut candidates = trash_candidates(vault_root, rel_path)?;
    let (backup, mut file) = loop {
        let Some(path) = candidates.next() else {
            unreachable!("trash candidates never run out");
        };
        ensure_parent(&path)?;
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => break (path, file),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(err).with_context(|| format!("Failed to create {}", path.display()))
            }
        }
    };
    file.write_all(&original)
        .and_then(|()| file.sync_all())
        .with_context(|| format!("Failed to back up the note to {}", backup.display()))?;
    write_atomic_no_follow(&abs_path, content.as_bytes())?;
    Ok((backup, file_mtime_and_size(&abs_path).0))
}

/// Renames/moves a note within the vault.
pub fn move_note(vault_root: &Path, src_rel: &str, dst_rel: &str) -> Result<String> {
    let src = safe_vault_path(vault_root, src_rel)?;
    if !src.is_file() {
        bail!("Source note not found: {src_rel}");
    }
    let raw_dst = dst_rel.replace('\\', "/");
    let with_md = if raw_dst.to_ascii_lowercase().ends_with(".md") {
        raw_dst
    } else {
        format!("{raw_dst}.md")
    };
    let Some(normalized_dst) = normalize_vault_rel_path("", &with_md) else {
        return Err(CodedError::new(
            "invalid_destination",
            format!("Destination must be a path within the vault: {dst_rel}"),
        )
        .into());
    };
    if cfg!(windows) && normalized_dst.contains(':') {
        return Err(CodedError::new(
            "invalid_destination",
            format!("Destination must be a path within the vault: {dst_rel}"),
        )
        .into());
    }
    let has_ignored_dir = normalized_dst
        .rsplit_once('/')
        .is_some_and(|(dir, _)| dir.split('/').any(is_ignored_dir_name));
    if has_ignored_dir || !is_markdown_file_path(&normalized_dst) {
        return Err(CodedError::new(
            "invalid_destination",
            format!(
                "Destination is outside the vault index: {normalized_dst} (dot-folders and a bare '.md' name are not indexed)"
            ),
        )
        .into());
    }
    // The moved note gets a link-safe file name; its folders stay as given.
    let normalized_dst = match normalized_dst.rsplit_once('/') {
        Some((dir, leaf)) => format!("{dir}/{}", new_note_leaf(leaf)),
        None => new_note_leaf(&normalized_dst),
    };
    let dst = safe_vault_path(vault_root, &normalized_dst).map_err(|err| {
        if err.is::<CodedError>() {
            CodedError::new("invalid_destination", err.to_string()).into()
        } else {
            err
        }
    })?;
    let mut case_only_same_dir_rename = false;
    match fs::symlink_metadata(&dst) {
        Ok(_) => {
            let same_parent = src.parent() == dst.parent();
            let diff_spelling = src.file_name() != dst.file_name()
                && src.file_name().zip(dst.file_name()).is_some_and(|(a, b)| {
                    a.to_string_lossy()
                        .eq_ignore_ascii_case(&b.to_string_lossy())
                });
            let same_canonical_entry = same_parent
                && diff_spelling
                && fs::canonicalize(&src)
                    .ok()
                    .zip(fs::canonicalize(&dst).ok())
                    .is_some_and(|(cs, cd)| cs == cd);
            if same_canonical_entry {
                case_only_same_dir_rename = true;
            } else {
                return Err(CodedError::new(
                    "already_exists",
                    format!("Destination note already exists: {normalized_dst}"),
                )
                .into());
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err).with_context(|| format!("Cannot inspect {}", dst.display())),
    }
    ensure_parent(&dst)?;
    if case_only_same_dir_rename {
        let parent = src
            .parent()
            .context("Cannot determine parent directory for case-only rename")?;
        let pid = std::process::id();
        let tmp = (0u64..1000)
            .map(|attempt| parent.join(format!(".obsidian-case-rename-{pid}-{attempt}.tmp")))
            .find(|candidate| fs::symlink_metadata(candidate).is_err())
            .context("Failed to allocate temporary path for case-only rename")?;
        fs::rename(&src, &tmp).with_context(|| {
            format!(
                "Failed to move {} -> temporary {}",
                src.display(),
                tmp.display()
            )
        })?;
        if let Err(err) = fs::rename(&tmp, &dst) {
            let _ = fs::rename(&tmp, &src);
            return Err(err).with_context(|| {
                format!(
                    "Failed to move {} -> {} (rolled back to {})",
                    tmp.display(),
                    dst.display(),
                    src.display()
                )
            });
        }
    } else {
        fs::rename(&src, &dst)
            .with_context(|| format!("Failed to move {} -> {}", src.display(), dst.display()))?;
    }
    Ok(normalized_dst)
}
