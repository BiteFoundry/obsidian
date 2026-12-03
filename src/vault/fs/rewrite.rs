use std::{collections::HashMap, fs, path::Path};

use anyhow::Result;
use bitefoundry_runtime::write_atomic_no_follow;

use super::links::resolve_move_wikilink_target;
use super::resolve::{
    decode_markdown_link_path, encode_markdown_link_path, is_local_attachment_dest,
    relative_markdown_path, resolve_attachment_staged, resolve_move_markdown_target_staged,
    same_file, PathBase,
};
use super::scan::{normalize_rel_path, scan_vault_markdown_files, title_from_rel_path};

use crate::vault::parser::{
    find_inline_code_end, find_matching_bracket, is_code_fence_opener, is_image_target,
    parse_inline_markdown_link_dest,
};
/// Rewrites incoming `[[wikilinks]]` and inline Markdown links across the vault after moving
/// `old_rel` -> `new_rel`, preserving headings, aliases, embeds, titles, fragments, and skipping
/// fenced/inline code. Returns the number of note files updated on disk.
pub fn rewrite_wikilinks_for_move(
    vault_root: &Path,
    old_rel: &str,
    new_rel: &str,
    all_paths_before_move: &[String],
    aliases_by_path: &HashMap<String, Vec<String>>,
) -> Result<usize> {
    Ok(rewrite_wikilinks_for_move_paths(
        vault_root,
        old_rel,
        new_rel,
        all_paths_before_move,
        aliases_by_path,
    )?
    .len())
}

/// Same as [`rewrite_wikilinks_for_move`], returning the relative paths of all notes rewritten on disk
/// so callers can update SQLite incrementally via `Storage::sync_paths` without a second vault scan.
pub(crate) fn rewrite_wikilinks_for_move_paths(
    vault_root: &Path,
    old_rel: &str,
    new_rel: &str,
    all_paths_before_move: &[String],
    aliases_by_path: &HashMap<String, Vec<String>>,
) -> Result<Vec<String>> {
    let mut all_paths_after: Vec<String> = all_paths_before_move
        .iter()
        .map(|p| {
            if p == old_rel {
                new_rel.to_string()
            } else {
                p.clone()
            }
        })
        .collect();
    if !all_paths_after.iter().any(|p| p == new_rel) {
        all_paths_after.push(new_rel.to_string());
    }

    let mut aliases_after = HashMap::new();
    for (p, al) in aliases_by_path {
        if p == old_rel {
            aliases_after.insert(new_rel.to_string(), al.clone());
        } else {
            aliases_after.insert(p.clone(), al.clone());
        }
    }

    let entries = scan_vault_markdown_files(vault_root)?;
    let mut updated_paths = Vec::new();
    for entry in entries {
        let Ok(raw) = fs::read_to_string(&entry.abs_path) else {
            continue;
        };
        if !raw.contains("[[") && !raw.contains("](") {
            continue;
        }
        let source_after = entry.rel_path.as_str();
        let source_before = if source_after == new_rel {
            old_rel
        } else {
            source_after
        };
        let is_case_only_rename = old_rel != new_rel && old_rel.eq_ignore_ascii_case(new_rel);
        let wikilink_replacement = |target_raw: &str| {
            if source_after == new_rel
                && (is_image_target(target_raw)
                    || (is_local_attachment_dest(target_raw)
                        && resolve_move_wikilink_target(
                            target_raw,
                            source_before,
                            all_paths_before_move,
                            aliases_by_path,
                        )
                        .is_none()))
            {
                if let Some((before_abs, base)) =
                    resolve_attachment_staged(vault_root, old_rel, target_raw)
                {
                    if let Some((after_abs, after_base)) =
                        resolve_attachment_staged(vault_root, new_rel, target_raw)
                    {
                        if same_file(&before_abs, &after_abs)
                            && (base != PathBase::Explicit || after_base == PathBase::Explicit)
                        {
                            return None;
                        }
                    }
                    let cand1 = normalize_rel_path(before_abs.strip_prefix(vault_root).ok()?);
                    if resolve_attachment_staged(vault_root, new_rel, &cand1)
                        .is_some_and(|(abs, _)| same_file(&before_abs, &abs))
                    {
                        return Some(cand1);
                    }
                    return Some(format!("/{cand1}"));
                }
            }
            let before = resolve_move_wikilink_target(
                target_raw,
                source_before,
                all_paths_before_move,
                aliases_by_path,
            )?;
            let expected = if before == old_rel { new_rel } else { &before };
            let resolve_after = |target: &str| {
                resolve_move_wikilink_target(target, source_after, &all_paths_after, &aliases_after)
            };
            if before == old_rel && is_case_only_rename {
                let raw_norm = target_raw.trim().replace('\\', "/");
                let has_md = raw_norm.to_ascii_lowercase().ends_with(".md");
                let new_no_ext = expected
                    .strip_suffix(".md")
                    .or_else(|| expected.strip_suffix(".MD"))
                    .unwrap_or(expected);
                let new_stem = title_from_rel_path(expected);
                let old_stem = title_from_rel_path(old_rel);
                if raw_norm.eq_ignore_ascii_case(old_rel)
                    || raw_norm.eq_ignore_ascii_case(new_no_ext)
                {
                    let updated = if has_md {
                        expected.to_owned()
                    } else {
                        new_no_ext.to_owned()
                    };
                    return (raw_norm != updated
                        && resolve_after(&updated).as_deref() == Some(expected))
                    .then_some(updated);
                }
                if raw_norm.eq_ignore_ascii_case(&old_stem)
                    || raw_norm.eq_ignore_ascii_case(&format!("{old_stem}.md"))
                {
                    let updated = if has_md {
                        format!("{new_stem}.md")
                    } else {
                        new_stem
                    };
                    return (raw_norm != updated
                        && resolve_after(&updated).as_deref() == Some(expected))
                    .then_some(updated);
                }
            }
            if resolve_after(target_raw).as_deref() == Some(expected) {
                return None;
            }

            let stem = title_from_rel_path(expected);
            if resolve_after(&stem).as_deref() == Some(expected) {
                return Some(stem);
            }
            let path = expected
                .strip_suffix(".md")
                .or_else(|| expected.strip_suffix(".MD"))
                .unwrap_or(expected);
            let explicit = if path.contains('/') {
                path.to_owned()
            } else {
                format!("/{path}")
            };
            (resolve_after(&explicit).as_deref() == Some(expected)).then_some(explicit)
        };
        let markdown_replacement = |path_raw: &str, angle_bracketed: bool| {
            let decoded = decode_markdown_link_path(path_raw)?;
            if is_local_attachment_dest(&decoded) {
                if source_after != new_rel {
                    return None;
                }
                let (before_abs, base) = resolve_attachment_staged(vault_root, old_rel, path_raw)?;
                if let Some((after_abs, after_base)) =
                    resolve_attachment_staged(vault_root, new_rel, path_raw)
                {
                    if same_file(&before_abs, &after_abs)
                        && (!base.is_file_relative() || after_base.is_file_relative())
                    {
                        return None;
                    }
                }
                let target_rel = normalize_rel_path(before_abs.strip_prefix(vault_root).ok()?);
                let relative = relative_markdown_path(new_rel, &target_rel);
                let encoded = encode_markdown_link_path(&relative, angle_bracketed);
                return (encoded != path_raw).then_some(encoded);
            }

            let (before, base) = resolve_move_markdown_target_staged(
                path_raw,
                source_before,
                all_paths_before_move,
            )?;
            let expected = if before == old_rel { new_rel } else { &before };
            let resolve_after = |path: &str| {
                resolve_move_markdown_target_staged(path, source_after, &all_paths_after)
            };
            let relative = relative_markdown_path(source_after, expected);
            let encoded = encode_markdown_link_path(&relative, angle_bracketed);
            if before == old_rel && is_case_only_rename {
                if path_raw != encoded
                    && resolve_after(&encoded).as_ref().map(|(p, _)| p.as_str()) == Some(expected)
                {
                    return Some(encoded);
                }
                return None;
            }
            if let Some((after_path, after_base)) = resolve_after(path_raw) {
                if after_path == expected
                    && !(base == PathBase::SourceFolder && after_base == PathBase::VaultRoot)
                {
                    return None;
                }
            }

            (resolve_after(&encoded).as_ref().map(|(p, _)| p.as_str()) == Some(expected))
                .then_some(encoded)
        };
        let Some(rewritten) =
            rewrite_markdown_links(&raw, &wikilink_replacement, &markdown_replacement)
        else {
            continue;
        };
        write_atomic_no_follow(&entry.abs_path, rewritten.as_bytes())?;
        updated_paths.push(entry.rel_path);
    }
    Ok(updated_paths)
}

fn rewrite_markdown_links(
    raw: &str,
    wikilink_replacement: &impl Fn(&str) -> Option<String>,
    markdown_replacement: &impl Fn(&str, bool) -> Option<String>,
) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut changed = false;
    let mut in_fence: Option<(char, usize)> = None;

    for raw_line in raw.split_inclusive('\n') {
        let (line, ending) = if let Some(line) = raw_line.strip_suffix("\r\n") {
            (line, "\r\n")
        } else if let Some(line) = raw_line.strip_suffix('\n') {
            (line, "\n")
        } else {
            (raw_line, "")
        };
        let trimmed = line.trim();
        if let Some((fc, flen)) = in_fence {
            let close_len = trimmed.chars().take_while(|&c| c == fc).count();
            if close_len >= flen && trimmed[close_len..].trim().is_empty() {
                in_fence = None;
            }
            out.push_str(raw_line);
            continue;
        }
        if let Some((fc, flen)) = is_code_fence_opener(trimmed) {
            in_fence = Some((fc, flen));
            out.push_str(raw_line);
            continue;
        }

        let (new_line, line_changed) =
            rewrite_line_links(line, wikilink_replacement, markdown_replacement);
        changed |= line_changed;
        out.push_str(&new_line);
        out.push_str(ending);
    }

    changed.then_some(out)
}

fn rewrite_line_links(
    line: &str,
    wikilink_replacement: &impl Fn(&str) -> Option<String>,
    markdown_replacement: &impl Fn(&str, bool) -> Option<String>,
) -> (String, bool) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut out = String::with_capacity(len);
    let mut changed = false;

    while i < len {
        // Preserve backslash-escaped delimiters so `\[...](...)` is not treated as a link
        if bytes[i] == b'\\' && i + 1 < len && matches!(bytes[i + 1], b'\\' | b'[' | b'`') {
            out.push_str(&line[i..i + 2]);
            i += 2;
            continue;
        }

        // Preserve inline code spans verbatim
        if bytes[i] == b'`' {
            if let Some(end) = find_inline_code_end(line, i) {
                out.push_str(&line[i..end]);
                i = end;
            } else {
                let ticks = bytes[i..].iter().take_while(|&&b| b == b'`').count();
                out.push_str(&line[i..i + ticks]);
                i += ticks;
            }
            continue;
        }

        if i + 1 < len && bytes[i] == b'[' && bytes[i + 1] == b'[' {
            if let Some(rel_close) = line[i + 2..].find("]]") {
                let inner = &line[i + 2..i + 2 + rel_close];
                let (target_and_heading, pipe_sep, alias_opt) = match inner.split_once('|') {
                    Some((lhs, rhs)) => match lhs.strip_suffix('\\') {
                        Some(stripped) => (stripped, "\\|", Some(rhs)),
                        None => (lhs, "|", Some(rhs)),
                    },
                    None => (inner, "|", None),
                };
                let (target_raw, heading_opt) = match target_and_heading.split_once('#') {
                    Some((lhs, rhs)) => (lhs, Some(rhs)),
                    None => (target_and_heading, None),
                };

                if let Some(target) = wikilink_replacement(target_raw) {
                    out.push_str("[[");
                    out.push_str(&target);
                    if let Some(h) = heading_opt {
                        out.push('#');
                        out.push_str(h);
                    }
                    if let Some(a) = alias_opt {
                        out.push_str(pipe_sep);
                        out.push_str(a);
                    }
                    out.push_str("]]");
                    changed = true;
                    i += 2 + rel_close + 2;
                    continue;
                }

                out.push_str(&line[i..i + 2 + rel_close + 2]);
                i += 2 + rel_close + 2;
                continue;
            }
        }

        if bytes[i] == b'[' {
            if let Some(close_bracket) = find_matching_bracket(line, i) {
                if bytes.get(close_bracket + 1) == Some(&b'(') {
                    if let Some(dest) = parse_inline_markdown_link_dest(line, close_bracket + 1) {
                        let raw_dest = &line[dest.dest_start..dest.dest_end];
                        let path_len = raw_dest.find('#').unwrap_or(raw_dest.len());
                        let path_raw = &raw_dest[..path_len];
                        if let Some(new_path) = markdown_replacement(path_raw, dest.angle_bracketed)
                        {
                            out.push_str(&line[i..dest.dest_start]);
                            out.push_str(&new_path);
                            out.push_str(&line[dest.dest_start + path_len..dest.close_end]);
                            changed = true;
                        } else {
                            out.push_str(&line[i..dest.close_end]);
                        }
                        i = dest.close_end;
                        continue;
                    }
                }
            }
        }

        let Some(ch) = line[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }

    (out, changed)
}
