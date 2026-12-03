use std::{
    fs,
    path::{Component, Path, PathBuf},
    time::UNIX_EPOCH,
};

use anyhow::{bail, Result};
use sha2::{Digest, Sha256};

use crate::{config::strip_verbatim_prefix, models::CodedError};
pub(super) const IGNORED_DIRS: &[&str] = &[".obsidian", ".git", ".trash", "node_modules"];

/// Returns `true` when a directory segment is excluded by Obsidian vault traversal rules.
pub fn is_ignored_dir_name(name: &str) -> bool {
    IGNORED_DIRS.iter().any(|&ig| name.eq_ignore_ascii_case(ig)) || name.starts_with('.')
}

/// Returns `true` when `path` ends with `.md` (case-insensitive).
pub fn is_markdown_file_path(path: &str) -> bool {
    let fname = path.rsplit(['/', '\\']).next().unwrap_or(path);
    fname.len() > 3 && fname.to_ascii_lowercase().ends_with(".md")
}

/// Strips Windows verbatim prefix (`\\?\`) and normalizes path separators for root prefix checks.
fn clean_fs_path_components(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let stripped = strip_verbatim_prefix(&raw);
    stripped.trim_end_matches('/').to_string()
}

/// Converts an absolute filesystem `path` inside `vault_root` (or `canonical_root`) into a
/// normalized POSIX relative path, returning `None` if outside the vault or inside an ignored/dot directory.
pub fn rel_path_in_vault(
    vault_root: &Path,
    canonical_root: Option<&Path>,
    path: &Path,
) -> Option<String> {
    let rel_raw = path
        .strip_prefix(vault_root)
        .ok()
        .or_else(|| canonical_root.and_then(|c| path.strip_prefix(c).ok()))
        .map(normalize_rel_path)
        .or_else(|| {
            let p_str = clean_fs_path_components(path);
            let roots = [Some(vault_root), canonical_root];
            for root in roots.into_iter().flatten() {
                let r_str = clean_fs_path_components(root);
                if r_str.is_empty() {
                    continue;
                }
                let matched_rest = if cfg!(windows) {
                    let p_low = p_str.to_ascii_lowercase();
                    let r_low = r_str.to_ascii_lowercase();
                    if p_low.starts_with(&r_low) && p_str.as_bytes().get(r_str.len()) == Some(&b'/')
                    {
                        Some(&p_str[r_str.len() + 1..])
                    } else {
                        None
                    }
                } else if p_str.starts_with(&r_str)
                    && p_str.as_bytes().get(r_str.len()) == Some(&b'/')
                {
                    Some(&p_str[r_str.len() + 1..])
                } else {
                    None
                };
                if let Some(rest) = matched_rest {
                    return Some(rest.trim_start_matches('/').to_string());
                }
            }
            None
        })?;

    if rel_raw.is_empty() {
        return None;
    }

    let mut segments = rel_raw.split('/').peekable();
    while let Some(seg) = segments.next() {
        if seg.is_empty() || seg == "." || seg == ".." {
            return None;
        }
        let is_last = segments.peek().is_none();
        if !is_last && is_ignored_dir_name(seg) {
            return None;
        }
    }
    Some(rel_raw)
}

/// Returns `true` if any path component of `rel_path` inside `vault_root` is a symlink.
pub fn has_symlink_component_in_vault(vault_root: &Path, rel_path: &str) -> bool {
    let mut cur = vault_root.to_path_buf();
    for seg in rel_path.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        cur.push(seg);
        if let Ok(meta) = fs::symlink_metadata(&cur) {
            if meta.file_type().is_symlink() {
                return true;
            }
        }
    }
    false
}

/// Resolves the canonical on-disk relative path inside `vault_root` when the target exists.
/// Useful on case-insensitive filesystems (Windows/macOS) to detect case-only renames.
pub fn canonical_rel_path_in_vault(
    vault_root: &Path,
    canonical_root: Option<&Path>,
    abs_path: &Path,
) -> Option<String> {
    let canon = fs::canonicalize(abs_path).ok()?;
    rel_path_in_vault(vault_root, canonical_root, &canon)
}

/// Computes raw SHA-256 digest bytes for content comparison.
pub fn content_sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

/// Computes lowercase hex SHA-256 digest for content comparison.
pub fn content_sha256_hex(bytes: &[u8]) -> String {
    crate::hex_encode(content_sha256_bytes(bytes))
}

/// Metadata of a discovered `.md` note on disk.
#[derive(Debug, Clone)]
pub struct DiskNoteEntry {
    pub rel_path: String,
    pub abs_path: PathBuf,
    pub title: String,
    pub folder: String,
    pub mtime_ms: i64,
    pub mtime_ns: i64,
    pub size_bytes: i64,
}

/// Metadata of a discovered `.html`/`.htm`/`.xhtml` file inside a vault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultHtmlFile {
    pub rel_path: String,
    pub abs_path: PathBuf,
    pub title: String,
    pub folder: String,
    pub mtime_ns: i64,
    pub size_bytes: i64,
}

/// Returns `true` when `path` has an `.html`, `.htm`, or `.xhtml` extension (ignoring `#` / `?` suffixes).
pub fn is_html_file_path(path: &str) -> bool {
    let base = path
        .split(['#', '?'])
        .next()
        .unwrap_or(path)
        .trim()
        .trim_matches(['<', '>']);
    let Some((_, ext)) = base.rsplit_once('.') else {
        return false;
    };
    matches!(ext.to_ascii_lowercase().as_str(), "html" | "htm" | "xhtml")
}

#[inline]
fn cmp_ascii_ignore_case(a: &str, b: &str) -> std::cmp::Ordering {
    a.bytes()
        .map(|c| c.to_ascii_lowercase())
        .cmp(b.bytes().map(|c| c.to_ascii_lowercase()))
}

#[inline]
fn mtime_ns_and_size_from_meta(meta: &fs::Metadata) -> (i64, i64) {
    let size_bytes = meta.len() as i64;
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
        .unwrap_or(0);
    (mtime_ns, size_bytes)
}

/// Walks a vault directory recursively for `.html`/`.htm`/`.xhtml` files, skipping hidden/system directories.
pub fn scan_vault_html_files(vault_root: &Path) -> Result<Vec<VaultHtmlFile>> {
    if !vault_root.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    walk_html_dir_recursive(vault_root, vault_root, &mut out)?;
    out.sort_by(|a, b| cmp_ascii_ignore_case(&a.rel_path, &b.rel_path));
    Ok(out)
}

/// Walks a single subdirectory inside `vault_root` recursively for `.html`/`.htm`/`.xhtml` files.
pub fn scan_vault_html_subdir(vault_root: &Path, subdir: &Path) -> Result<Vec<VaultHtmlFile>> {
    let is_real_dir = fs::symlink_metadata(subdir)
        .map(|m| m.file_type().is_dir() && !m.file_type().is_symlink())
        .unwrap_or(false);
    if !is_real_dir {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    walk_html_dir_recursive(vault_root, subdir, &mut out)?;
    out.sort_by(|a, b| cmp_ascii_ignore_case(&a.rel_path, &b.rel_path));
    Ok(out)
}

fn walk_html_dir_recursive(root: &Path, dir: &Path, out: &mut Vec<VaultHtmlFile>) -> Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(_) => return Ok(()),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            if is_ignored_dir_name(&name) {
                continue;
            }
            walk_html_dir_recursive(root, &path, out)?;
        } else if ft.is_file() && is_html_file_path(&name) {
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let rel_path = normalize_rel_path(rel);
            let title = name.to_string();
            let folder = folder_from_rel_path(&rel_path);
            let (mtime_ns, size_bytes) = entry
                .metadata()
                .map(|m| mtime_ns_and_size_from_meta(&m))
                .unwrap_or_else(|_| file_mtime_ns_and_size(&path));
            out.push(VaultHtmlFile {
                rel_path,
                abs_path: path,
                title,
                folder,
                mtime_ns,
                size_bytes,
            });
        }
    }
    Ok(())
}

/// Result of a full vault scan: the Markdown files found, plus the directories whose listing
/// failed and whose notes may therefore still exist on disk.
#[derive(Default)]
pub struct VaultScan {
    pub entries: Vec<DiskNoteEntry>,
    /// Vault-relative directories (`""` is the vault root) that could not be read completely.
    pub unreadable_dirs: Vec<String>,
}

/// Walks a vault directory recursively for `.md` files, skipping hidden/system directories.
pub fn scan_vault_markdown_files(vault_root: &Path) -> Result<Vec<DiskNoteEntry>> {
    Ok(scan_vault_markdown_files_report(vault_root)?.entries)
}

/// Like [`scan_vault_markdown_files`], and also reports the directories that could not be read
/// so the caller does not mistake their notes for deleted ones.
pub fn scan_vault_markdown_files_report(vault_root: &Path) -> Result<VaultScan> {
    if !vault_root.is_dir() {
        bail!("Vault directory does not exist: {}", vault_root.display());
    }
    let mut scan = VaultScan::default();
    walk_dir_recursive(
        vault_root,
        vault_root,
        &mut scan.entries,
        &mut scan.unreadable_dirs,
    )?;
    scan.entries
        .sort_by(|a, b| cmp_ascii_ignore_case(&a.rel_path, &b.rel_path));
    scan.unreadable_dirs.sort();
    scan.unreadable_dirs.dedup();
    Ok(scan)
}

/// Walks a single subdirectory inside `vault_root` recursively for `.md` files.
pub fn scan_vault_markdown_subdir(vault_root: &Path, subdir: &Path) -> Result<Vec<DiskNoteEntry>> {
    let is_real_dir = fs::symlink_metadata(subdir)
        .map(|m| m.file_type().is_dir() && !m.file_type().is_symlink())
        .unwrap_or(false);
    if !is_real_dir {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    walk_dir_recursive(vault_root, subdir, &mut out, &mut Vec::new())?;
    out.sort_by(|a, b| cmp_ascii_ignore_case(&a.rel_path, &b.rel_path));
    Ok(out)
}

fn walk_dir_recursive(
    root: &Path,
    dir: &Path,
    out: &mut Vec<DiskNoteEntry>,
    unreadable: &mut Vec<String>,
) -> Result<()> {
    let rel_dir = || {
        dir.strip_prefix(root)
            .map(normalize_rel_path)
            .unwrap_or_default()
    };
    let entries = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(err) => {
            // A directory that vanished mid-scan is gone; any other failure (permissions,
            // I/O) means the notes below it may still exist.
            if err.kind() != std::io::ErrorKind::NotFound {
                unreadable.push(rel_dir());
            }
            return Ok(());
        }
    };
    for entry in entries {
        let Ok(entry) = entry else {
            unreadable.push(rel_dir());
            continue;
        };
        let path = entry.path();
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        let Ok(ft) = entry.file_type() else {
            unreadable.push(rel_dir());
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            if is_ignored_dir_name(&name) {
                continue;
            }
            walk_dir_recursive(root, &path, out, unreadable)?;
        } else if ft.is_file() {
            if !is_markdown_file_path(&name) {
                continue;
            }
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let rel_path = normalize_rel_path(rel);
            let title = title_from_rel_path(&rel_path);
            let folder = folder_from_rel_path(&rel_path);
            let (mtime_ns, size_bytes) = entry
                .metadata()
                .map(|m| mtime_ns_and_size_from_meta(&m))
                .unwrap_or_else(|_| file_mtime_ns_and_size(&path));
            let mtime_ms = mtime_ns / 1_000_000;
            out.push(DiskNoteEntry {
                rel_path,
                abs_path: path,
                title,
                folder,
                mtime_ms,
                mtime_ns,
                size_bytes,
            });
        }
    }
    Ok(())
}

/// Reads `(mtime_ns, size_bytes)` from a file's filesystem metadata with nanosecond precision.
pub fn file_mtime_ns_and_size(path: &Path) -> (i64, i64) {
    fs::metadata(path)
        .map(|m| mtime_ns_and_size_from_meta(&m))
        .unwrap_or((0, 0))
}

/// Reads `(mtime_ms, size_bytes)` from a file's filesystem metadata using the exact
/// same clock conversion as `scan_vault_markdown_files`.
pub fn file_mtime_and_size(path: &Path) -> (i64, i64) {
    let (mtime_ns, size_bytes) = file_mtime_ns_and_size(path);
    (mtime_ns / 1_000_000, size_bytes)
}

/// Builds a disk-versioned cache key for inline halfblock image previews.
pub fn inline_image_cache_key(abs_path: &Path) -> String {
    let (mtime_ns, size_bytes) = file_mtime_ns_and_size(abs_path);
    format!(
        "inline:{}:{}:{}",
        abs_path.to_string_lossy(),
        mtime_ns,
        size_bytes
    )
}

pub fn normalize_rel_path(rel: &Path) -> String {
    rel.to_string_lossy()
        .replace('\\', "/")
        .trim_start_matches("./")
        .trim_start_matches('/')
        .to_string()
}

pub fn title_from_rel_path(rel_path: &str) -> String {
    let fname = rel_path.rsplit('/').next().unwrap_or(rel_path);
    fname
        .strip_suffix(".md")
        .or_else(|| fname.strip_suffix(".MD"))
        .unwrap_or(fname)
        .to_string()
}

pub fn folder_from_rel_path(rel_path: &str) -> String {
    match rel_path.rsplit_once('/') {
        Some((dir, _)) => dir.to_string(),
        None => String::new(),
    }
}

/// Validates and joins a relative note path safely inside `vault_root` (preventing path traversal).
pub fn safe_vault_path(vault_root: &Path, rel_path: &str) -> Result<PathBuf> {
    let cleaned = rel_path.trim().replace('\\', "/");
    let cleaned = cleaned.trim_start_matches('/');
    let mut joined = vault_root.to_path_buf();
    let mut last_existing = None;
    for comp in cleaned.split('/') {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp == ".." {
            return Err(CodedError::new(
                "invalid_argument",
                format!("Invalid path traversal ('..'): {rel_path}"),
            )
            .into());
        }
        // On Windows `PathBuf::push("C:foo")` replaces the whole base, and `name:stream` addresses
        // an NTFS alternate data stream. On Unix `:` is an ordinary filename character.
        if cfg!(windows) && comp.contains(':') {
            return Err(CodedError::new(
                "invalid_argument",
                format!(
                    "Path component '{comp}' is not allowed (drive prefix or stream separator): {rel_path}"
                ),
            )
            .into());
        }
        // Structural check: the component must be exactly one plain name.
        let mut parts = Path::new(comp).components();
        if !matches!(
            (parts.next(), parts.next()),
            (Some(Component::Normal(_)), None)
        ) {
            return Err(CodedError::new(
                "invalid_argument",
                format!("Path component '{comp}' is not allowed: {rel_path}"),
            )
            .into());
        }
        joined.push(comp);
        match fs::symlink_metadata(&joined) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(CodedError::new(
                        "invalid_argument",
                        format!("Symlink in vault path: {rel_path}"),
                    )
                    .into());
                }
                last_existing = Some(joined.clone());
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    if joined == vault_root {
        return Err(CodedError::new("invalid_argument", "Note path cannot be empty").into());
    }
    if let Some(existing) = last_existing {
        if !existing
            .canonicalize()?
            .starts_with(vault_root.canonicalize()?)
        {
            return Err(CodedError::new(
                "invalid_argument",
                format!("Path escapes the vault root: {rel_path}"),
            )
            .into());
        }
    }
    Ok(joined)
}

/// A note created by the app must be visible to the vault index.
pub(super) fn new_note_path(root: &Path, rel: &str) -> Result<PathBuf> {
    let path = safe_vault_path(root, rel)?;
    if !is_markdown_file_path(rel)
        || path
            .strip_prefix(root)?
            .iter()
            .any(|name| is_ignored_dir_name(&name.to_string_lossy()))
    {
        return Err(CodedError::new(
            "invalid_argument",
            format!("Note path is outside the vault index: {rel}"),
        )
        .into());
    }
    Ok(path)
}
