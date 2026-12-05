use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

use super::links::VaultLinkIndex;
use super::scan::{folder_from_rel_path, is_html_file_path, normalize_rel_path, IGNORED_DIRS};
use crate::{
    models::{InlineSpan, NoteBlock, NoteDetail, NoteImageRef, ParsedNote},
    vault::parser::{is_image_target, mime_type_for_path},
};
pub(super) fn normalize_vault_rel_path(base_folder: &str, raw_path: &str) -> Option<String> {
    let mut components: Vec<&str> = base_folder.split('/').filter(|s| !s.is_empty()).collect();
    for comp in raw_path.split('/') {
        match comp {
            "" | "." => {}
            ".." => {
                components.pop()?;
            }
            _ => components.push(comp),
        }
    }
    (!components.is_empty()).then(|| components.join("/"))
}

pub(super) fn has_uri_scheme(raw: &str) -> bool {
    let Some((scheme, _)) = raw.split_once(':') else {
        return false;
    };
    let mut chars = scheme.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

pub(super) fn decode_markdown_link_path(path_raw: &str) -> Option<String> {
    let mut unescaped = String::with_capacity(path_raw.len());
    let mut chars = path_raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next_if(|c| c.is_ascii_punctuation()) {
                unescaped.push(next);
                continue;
            }
        }
        unescaped.push(ch);
    }
    percent_encoding::percent_decode_str(&unescaped)
        .decode_utf8()
        .ok()
        .map(std::borrow::Cow::into_owned)
}

/// Splits a Markdown link destination into `(raw_path, optional_heading)` when it targets a
/// local Markdown note rather than an external URL, same-note anchor, image, HTML, or other binary file.
pub fn extract_local_markdown_note_link(url: &str) -> Option<(String, Option<String>)> {
    let trimmed = url.trim().trim_matches(['<', '>']);
    let (raw_path, heading) = match trimmed.split_once('#') {
        Some((p, h)) => {
            let h_clean = h.trim();
            (p.trim(), (!h_clean.is_empty()).then(|| h_clean.to_string()))
        }
        None => (trimmed, None),
    };
    if raw_path.is_empty() || raw_path.starts_with("//") || has_uri_scheme(raw_path) {
        return None;
    }
    let decoded = decode_markdown_link_path(raw_path)?;
    let decoded_norm = decoded.replace('\\', "/");
    if decoded_norm.is_empty()
        || decoded_norm.starts_with("//")
        || has_uri_scheme(&decoded_norm)
        || is_image_target(&decoded_norm)
        || is_html_file_path(&decoded_norm)
    {
        return None;
    }
    let fname = decoded_norm.rsplit('/').next().unwrap_or(&decoded_norm);
    if fname.is_empty() || fname == "." || fname == ".." {
        return None;
    }
    let lower = fname.to_ascii_lowercase();
    if !lower.ends_with(".md") && fname.contains('.') {
        return None;
    }
    Some((raw_path.to_string(), heading))
}

/// Resolves an inline Markdown link destination path from `source_rel` against known vault note paths.
pub fn resolve_markdown_link_from_source(
    path_raw: &str,
    source_rel: &str,
    paths: &[String],
) -> Option<String> {
    resolve_move_markdown_target(path_raw, source_rel, paths)
}

/// Resolves an inline Markdown link destination path from `source_rel` against known vault note paths.
pub(super) fn resolve_move_markdown_target(
    path_raw: &str,
    source_rel: &str,
    paths: &[String],
) -> Option<String> {
    resolve_move_markdown_target_staged(path_raw, source_rel, paths).map(|(path, _)| path)
}

pub(super) fn resolve_move_markdown_target_staged(
    path_raw: &str,
    source_rel: &str,
    paths: &[String],
) -> Option<(String, PathBase)> {
    fn unique<'a>(mut matches: impl Iterator<Item = &'a String>) -> Option<String> {
        let first = matches.next()?;
        matches.next().is_none().then(|| first.clone())
    }

    if path_raw.is_empty() || path_raw.starts_with("//") || has_uri_scheme(path_raw) {
        return None;
    }

    let decoded = decode_markdown_link_path(path_raw)?;
    if decoded.is_empty()
        || decoded.starts_with("//")
        || has_uri_scheme(&decoded)
        || is_image_target(&decoded)
    {
        return None;
    }

    let match_path = |candidate: &str| -> Option<String> {
        let with_md = if candidate.to_ascii_lowercase().ends_with(".md") {
            candidate.to_owned()
        } else {
            format!("{candidate}.md")
        };
        unique(paths.iter().filter(|p| p.eq_ignore_ascii_case(&with_md)))
    };

    let source_folder = folder_from_rel_path(source_rel);

    if let Some(rooted) = decoded.strip_prefix('/') {
        let normalized = normalize_vault_rel_path("", rooted)?;
        return match_path(&normalized).map(|p| (p, PathBase::Rooted));
    }
    if decoded.starts_with("./") || decoded.starts_with("../") {
        let normalized = normalize_vault_rel_path(&source_folder, &decoded)?;
        return match_path(&normalized).map(|p| (p, PathBase::Explicit));
    }

    if let Some(normalized) = normalize_vault_rel_path(&source_folder, &decoded) {
        if let Some(found) = match_path(&normalized) {
            return Some((found, PathBase::SourceFolder));
        }
    }
    if !source_folder.is_empty() {
        if let Some(normalized) = normalize_vault_rel_path("", &decoded) {
            return match_path(&normalized).map(|p| (p, PathBase::VaultRoot));
        }
    }
    None
}

/// True for a local destination whose last segment has an extension other than .md.
pub(crate) fn is_local_attachment_dest(decoded: &str) -> bool {
    let trimmed = decoded.trim().trim_matches(['<', '>']);
    let path_part = trimmed
        .split('#')
        .next()
        .unwrap_or(trimmed)
        .replace('\\', "/");
    if path_part.is_empty() || path_part.starts_with("//") || has_uri_scheme(&path_part) {
        return false;
    }
    let last = path_part.rsplit('/').next().unwrap_or(&path_part);
    if last.is_empty() || last == "." || last == ".." {
        return false;
    }
    let Some((_, ext)) = last.rsplit_once('.') else {
        return false;
    };
    !ext.is_empty() && !ext.eq_ignore_ascii_case("md")
}

pub(super) fn same_file(a: &Path, b: &Path) -> bool {
    fs::canonicalize(a)
        .ok()
        .zip(fs::canonicalize(b).ok())
        .is_some_and(|(ca, cb)| ca == cb)
}

pub(super) fn relative_markdown_path(source_rel: &str, target_rel: &str) -> String {
    let source_folder = folder_from_rel_path(source_rel);
    let source_parts: Vec<&str> = source_folder.split('/').filter(|s| !s.is_empty()).collect();
    let target_parts: Vec<&str> = target_rel.split('/').filter(|s| !s.is_empty()).collect();

    let common_len = source_parts
        .iter()
        .zip(
            target_parts
                .iter()
                .take(target_parts.len().saturating_sub(1)),
        )
        .take_while(|(a, b)| a.eq_ignore_ascii_case(b))
        .count();

    let mut rel_parts: Vec<&str> = Vec::with_capacity(
        source_parts.len().saturating_sub(common_len)
            + target_parts.len().saturating_sub(common_len),
    );
    rel_parts.extend(std::iter::repeat_n(
        "..",
        source_parts.len().saturating_sub(common_len),
    ));
    for part in &target_parts[common_len..] {
        rel_parts.push(part);
    }
    rel_parts.join("/")
}

pub(super) fn encode_markdown_link_path(rel_path: &str, angle_bracketed: bool) -> String {
    use std::fmt::Write as _;

    let mut out = String::with_capacity(rel_path.len());
    for ch in rel_path.chars() {
        if ch.is_ascii() {
            let byte = ch as u8;
            let needs_encode = if angle_bracketed {
                byte < 0x20
                    || byte == 0x7F
                    || matches!(byte, b'%' | b'#' | b'?' | b'<' | b'>' | b'\\')
            } else {
                byte <= 0x20
                    || byte == 0x7F
                    || matches!(
                        byte,
                        b'%' | b'#' | b'?' | b'(' | b')' | b'<' | b'>' | b'"' | b'\\' | b'[' | b']'
                    )
            };
            if needs_encode {
                let _ = write!(out, "%{byte:02X}");
            } else {
                out.push(ch);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// How a local link destination was matched. SourceFolder and Explicit depend on the
/// referring note's folder; the others do not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathBase {
    Rooted,
    Explicit,
    SourceFolder,
    VaultRoot,
    AttachmentDir,
    NameSearch,
}

impl PathBase {
    pub(super) fn is_file_relative(self) -> bool {
        matches!(self, Self::Explicit | Self::SourceFolder)
    }
}

/// Resolves a local attachment destination and reports the stage that matched.
pub(crate) fn resolve_attachment_staged(
    vault_root: &Path,
    note_rel_path: &str,
    raw_target: &str,
) -> Option<(PathBuf, PathBase)> {
    let trimmed = raw_target.trim().trim_matches(['<', '>']);
    if let Some(found) = resolve_attachment_staged_once(vault_root, note_rel_path, trimmed) {
        return Some(found);
    }
    let decoded = decode_markdown_link_path(trimmed)?;
    if decoded != trimmed {
        return resolve_attachment_staged_once(vault_root, note_rel_path, &decoded);
    }
    None
}

fn resolve_attachment_staged_once(
    vault_root: &Path,
    note_rel_path: &str,
    candidate: &str,
) -> Option<(PathBuf, PathBase)> {
    let norm = candidate.replace('\\', "/");
    if norm.is_empty() || norm.starts_with("//") || has_uri_scheme(&norm) {
        return None;
    }

    let rooted = norm.starts_with('/');
    let t = norm.trim_start_matches('/');
    if t.is_empty() {
        return None;
    }

    let has_parent = t.split('/').any(|seg| seg == "..");
    let explicit = t.starts_with("./") || t.starts_with("../") || has_parent;

    if !rooted {
        let note_folder = folder_from_rel_path(note_rel_path);
        if let Some(rel) = normalize_vault_rel_path(&note_folder, t) {
            let cand = vault_root.join(&rel);
            if cand.is_file() {
                let stage = if explicit {
                    PathBase::Explicit
                } else {
                    PathBase::SourceFolder
                };
                return Some((cand, stage));
            }
        }
    }

    if has_parent {
        if rooted {
            if let Some(rel) = normalize_vault_rel_path("", t) {
                let cand = vault_root.join(&rel);
                if cand.is_file() {
                    return Some((cand, PathBase::Rooted));
                }
            }
        }
        return None;
    }

    let c = t.trim_start_matches("./");
    if c.is_empty() {
        return None;
    }
    let root_cand = vault_root.join(c);
    if root_cand.is_file() {
        let stage = if rooted {
            PathBase::Rooted
        } else {
            PathBase::VaultRoot
        };
        return Some((root_cand, stage));
    }

    for sub in [
        "Attachments",
        "attachments",
        "assets",
        "Assets",
        "media",
        "images",
    ] {
        let cand = vault_root.join(sub).join(c);
        if cand.is_file() {
            return Some((cand, PathBase::AttachmentDir));
        }
    }

    let target_fname = c.rsplit('/').next().unwrap_or(c);
    find_attachment_by_name(vault_root, target_fname).map(|p| (p, PathBase::NameSearch))
}

/// Resolves an embedded image/attachment target relative to the note folder, vault root, or common attachment dirs.
pub fn resolve_attachment_path(
    vault_root: &Path,
    note_rel_path: &str,
    raw_target: &str,
) -> Option<PathBuf> {
    resolve_attachment_staged(vault_root, note_rel_path, raw_target).map(|(path, _)| path)
}

fn find_attachment_by_name(dir: &Path, filename: &str) -> Option<PathBuf> {
    let rd = fs::read_dir(dir).ok()?;
    for entry in rd.flatten() {
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if ft.is_dir() {
            if IGNORED_DIRS
                .iter()
                .any(|&ig| name_str.eq_ignore_ascii_case(ig))
                || name_str.starts_with('.')
            {
                continue;
            }
            if let Some(found) = find_attachment_by_name(&entry.path(), filename) {
                return Some(found);
            }
        } else if ft.is_file() && name_str.eq_ignore_ascii_case(filename) {
            return Some(entry.path());
        }
    }
    None
}

/// Populates `resolved_path` on inline wikilinks & image embeds inside a `ParsedNote`.
pub fn hydrate_parsed_note_links(
    vault_root: &Path,
    note_rel_path: &str,
    parsed: &mut ParsedNote,
    all_rel_paths: &[String],
    aliases_by_path: &HashMap<String, Vec<String>>,
) -> Vec<NoteImageRef> {
    let index = VaultLinkIndex::build(all_rel_paths, aliases_by_path);
    hydrate_parsed_note_links_indexed(vault_root, note_rel_path, parsed, &index)
}

pub(crate) fn hydrate_parsed_note_links_indexed(
    vault_root: &Path,
    note_rel_path: &str,
    parsed: &mut ParsedNote,
    index: &VaultLinkIndex,
) -> Vec<NoteImageRef> {
    let mut images = Vec::new();
    hydrate_blocks(
        vault_root,
        note_rel_path,
        &mut parsed.blocks,
        index,
        &mut images,
    );
    images
}

fn hydrate_blocks(
    vault_root: &Path,
    note_rel_path: &str,
    blocks: &mut [NoteBlock],
    index: &VaultLinkIndex,
    images: &mut Vec<NoteImageRef>,
) {
    for block in blocks {
        match block {
            NoteBlock::Heading { spans, .. }
            | NoteBlock::Paragraph { spans, .. }
            | NoteBlock::Task { spans, .. }
            | NoteBlock::BulletItem { spans, .. }
            | NoteBlock::NumberedItem { spans, .. }
            | NoteBlock::FootnoteDef { spans, .. } => {
                resolve_spans(spans, note_rel_path, index);
            }
            NoteBlock::Callout { body_blocks, .. } => {
                hydrate_blocks(vault_root, note_rel_path, body_blocks, index, images);
            }
            NoteBlock::Blockquote { blocks, .. } => {
                hydrate_blocks(vault_root, note_rel_path, blocks, index, images);
            }
            NoteBlock::Table { headers, rows, .. } => {
                for cell in headers {
                    resolve_spans(cell, note_rel_path, index);
                }
                for row in rows {
                    for cell in row {
                        resolve_spans(cell, note_rel_path, index);
                    }
                }
            }
            NoteBlock::NoteEmbed {
                target,
                resolved_path,
                ..
            } => {
                *resolved_path = index.resolve_wikilink(target, note_rel_path);
            }
            NoteBlock::ImageEmbed {
                raw_target,
                alt,
                resolved_path,
                line_no,
                ..
            } if is_image_target(raw_target) => {
                if let Some(abs) = resolve_attachment_path(vault_root, note_rel_path, raw_target) {
                    *resolved_path = Some(abs.clone());
                    images.push(NoteImageRef {
                        raw_target: raw_target.clone(),
                        display_name: alt.clone(),
                        mime_type: mime_type_for_path(raw_target).to_string(),
                        abs_path: abs,
                        line_no: *line_no,
                    });
                }
            }
            _ => {}
        }
    }
}

/// Rewrites a loaded note's attachment paths for a remote client: vault-relative `/` paths, and
/// no path for a file outside the vault.
pub(crate) fn relativize_note_paths(detail: &mut NoteDetail, vault_root: &Path) {
    let relative = |path: &Path| {
        let rel = path.strip_prefix(vault_root).ok()?;
        Some(PathBuf::from(normalize_rel_path(rel)))
    };
    detail
        .images
        .retain_mut(|image| match relative(&image.abs_path) {
            Some(rel) => {
                image.abs_path = rel;
                true
            }
            None => false,
        });
    relativize_blocks(&mut detail.parsed.blocks, &relative);
}

fn relativize_blocks(blocks: &mut [NoteBlock], relative: &dyn Fn(&Path) -> Option<PathBuf>) {
    for block in blocks {
        match block {
            NoteBlock::Callout {
                body_blocks: blocks,
                ..
            }
            | NoteBlock::Blockquote { blocks, .. } => relativize_blocks(blocks, relative),
            NoteBlock::ImageEmbed { resolved_path, .. } => {
                *resolved_path = resolved_path.as_deref().and_then(relative);
            }
            _ => {}
        }
    }
}

/// An error with its causes for a remote client, paths inside the vault shown relative to it.
pub(crate) fn remote_error_message(err: &anyhow::Error, vault_root: &Path) -> String {
    let prefix = format!("{}{}", vault_root.display(), std::path::MAIN_SEPARATOR);
    format!("{err:#}").replace(&prefix, "")
}

fn resolve_spans(spans: &mut [InlineSpan], source_rel: &str, index: &VaultLinkIndex) {
    for span in spans {
        if let InlineSpan::Wikilink {
            target,
            resolved_path,
            ..
        } = span
        {
            *resolved_path = index.resolve_wikilink(target, source_rel);
        }
    }
}
