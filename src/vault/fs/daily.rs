use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

use anyhow::Result;
use bitefoundry_runtime::write_atomic_no_follow;
use chrono::{Datelike, Local, NaiveDate};

use super::links::note_name_key;
use super::scan::{new_note_path, safe_vault_path, title_from_rel_path};
use crate::{config::VaultProfile, models::CodedError};
/// Reads Obsidian's `.obsidian/daily-notes.json` (when present) to determine daily notes folder & format.
pub fn daily_note_settings(vault: &VaultProfile) -> (String, String) {
    let mut folder = vault
        .daily_folder
        .clone()
        .unwrap_or_else(|| "Daily Notes".to_string());
    let mut format = vault
        .daily_format
        .clone()
        .unwrap_or_else(|| "YYYY-MM-DD".to_string());

    let cfg_path = vault.path.join(".obsidian").join("daily-notes.json");
    if let Ok(raw) = fs::read_to_string(cfg_path) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
            if vault.daily_folder.is_none() {
                // A present `folder` is used even when empty: in Obsidian `""` (or `/`) means
                // the vault root. Only a missing key keeps the `Daily Notes` default.
                if let Some(f) = val.get("folder").and_then(|v| v.as_str()) {
                    folder = f.trim().trim_matches('/').trim().to_string();
                }
            }
            if vault.daily_format.is_none() {
                if let Some(fmt) = val.get("format").and_then(|v| v.as_str()) {
                    if !fmt.trim().is_empty() {
                        format = fmt.trim().to_string();
                    }
                }
            }
        }
    }
    (folder, format)
}

const MOMENT_MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const MOMENT_WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
/// Moment date tokens this formatter understands, longest first within each letter.
const MOMENT_TOKENS: [&str; 19] = [
    "YYYY", "YY", "MMMM", "MMM", "MM", "M", "DDDD", "DDD", "DD", "Do", "D", "dddd", "ddd", "dd",
    "d", "Q", "WW", "W", "GGGG",
];

fn ordinal_suffix(n: u32) -> &'static str {
    match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    }
}

/// Formats `date` with an Obsidian (Moment.js) date format such as `YYYY-MM-DD dddd`.
///
/// Supported tokens: `YYYY` `YY` `MMMM` `MMM` `MM` `M` `DDDD` `DDD` `DD` `Do` `D` `dddd` `ddd`
/// `dd` `d` `Q` `WW` `W` `GGGG`, plus `[literal text]`. Everything else is copied as is, so no
/// input can fail. Month and weekday names are English (Obsidian uses the app locale).
pub fn format_moment_date(fmt: &str, date: NaiveDate) -> String {
    let month = MOMENT_MONTHS[date.month0() as usize];
    let weekday_index = date.weekday().num_days_from_sunday();
    let weekday = MOMENT_WEEKDAYS[weekday_index as usize];
    let iso = date.iso_week();

    let mut out = String::with_capacity(fmt.len() + 8);
    let mut rest = fmt;
    while let Some(ch) = rest.chars().next() {
        if ch == '[' {
            if let Some(end) = rest.find(']') {
                out.push_str(&rest[1..end]);
                rest = &rest[end + 1..];
                continue;
            }
        }
        let Some(token) = MOMENT_TOKENS.iter().find(|t| rest.starts_with(**t)) else {
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
            continue;
        };
        match *token {
            "YYYY" => out.push_str(&format!("{:04}", date.year())),
            "YY" => out.push_str(&format!("{:02}", date.year().rem_euclid(100))),
            "MMMM" => out.push_str(month),
            "MMM" => out.push_str(&month[..3]),
            "MM" => out.push_str(&format!("{:02}", date.month())),
            "M" => out.push_str(&date.month().to_string()),
            "DDDD" => out.push_str(&format!("{:03}", date.ordinal())),
            "DDD" => out.push_str(&date.ordinal().to_string()),
            "DD" => out.push_str(&format!("{:02}", date.day())),
            "Do" => out.push_str(&format!("{}{}", date.day(), ordinal_suffix(date.day()))),
            "D" => out.push_str(&date.day().to_string()),
            "dddd" => out.push_str(weekday),
            "ddd" => out.push_str(&weekday[..3]),
            "dd" => out.push_str(&weekday[..2]),
            "d" => out.push_str(&weekday_index.to_string()),
            "Q" => out.push_str(&(date.month0() / 3 + 1).to_string()),
            "WW" => out.push_str(&format!("{:02}", iso.week())),
            "W" => out.push_str(&iso.week().to_string()),
            _ => out.push_str(&format!("{:04}", iso.year())),
        }
        rest = &rest[token.len()..];
    }
    out
}

/// `Some` for a strict `YYYY-MM-DD` calendar date, `None` for any other string.
fn parse_iso_date(s: &str) -> Option<NaiveDate> {
    let bytes = s.as_bytes();
    let shape_ok = bytes.len() == 10
        && bytes.iter().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                *b == b'-'
            } else {
                b.is_ascii_digit()
            }
        });
    if !shape_ok {
        return None;
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

/// Opens or creates a Daily Note, returning `(rel_path, abs_path, created)`.
///
/// The file name follows the vault's Moment date format. `date_override` picks the day when it
/// is a `YYYY-MM-DD` date; any other non-empty override is used as the file name as given.
pub fn ensure_daily_note(
    vault: &VaultProfile,
    date_override: Option<&str>,
) -> Result<(String, PathBuf, bool)> {
    let (folder, fmt) = daily_note_settings(vault);
    let format_date = |date: NaiveDate| {
        let name = format_moment_date(&fmt, date);
        if name.trim().is_empty() {
            format_moment_date("YYYY-MM-DD", date)
        } else {
            name
        }
    };
    let date_str = match date_override.map(str::trim).filter(|s| !s.is_empty()) {
        Some(d) => match parse_iso_date(d) {
            Some(date) => format_date(date),
            None => d.to_string(),
        },
        None => format_date(Local::now().date_naive()),
    };
    let rel_path = if folder.is_empty() {
        format!("{date_str}.md")
    } else {
        format!("{}/{date_str}.md", folder.trim_matches('/'))
    };
    let abs_path = new_note_path(&vault.path, &rel_path)?;
    if abs_path.is_file() {
        return Ok((rel_path, abs_path, false));
    }
    // A new note's file name gets `_` for link syntax; its folders stay as they are. The OS name
    // rules were checked above: Windows refuses `:`, a valid name character elsewhere.
    let rel_path = match rel_path.rsplit_once('/') {
        Some((dir, leaf)) => format!("{dir}/{}", leaf.replace(LINK_SYNTAX_CHARS, "_")),
        None => rel_path.replace(LINK_SYNTAX_CHARS, "_"),
    };
    let abs_path = new_note_path(&vault.path, &rel_path)?;
    if abs_path.is_file() {
        return Ok((rel_path, abs_path, false));
    }

    // A format such as `YYYY/MM/YYYY-MM-DD` puts the note in nested folders; the note itself is
    // named by the last segment.
    let date_str = date_str
        .replace('\\', "/")
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_string();
    let body = format!(
        "---\ncreated: {date_str}\ntags: [daily]\n---\n\n# {date_str}\n\n## Focus\n\n- [ ] Review priorities and notes\n\n## Notes\n\n"
    );
    write_atomic_no_follow(&abs_path, body.as_bytes())?;
    Ok((rel_path, abs_path, true))
}

/// Saves a pasted PNG or attached local file into the vault's attachments folder and returns the filename.
pub fn save_vault_attachment(
    vault: &VaultProfile,
    filename: &str,
    bytes: &[u8],
) -> Result<(String, PathBuf)> {
    let folder = vault
        .attachments_folder
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Attachments");
    let clean_name = sanitize_attachment_filename(filename);
    let rel = format!("{}/{clean_name}", folder.trim_matches('/'));
    let abs = safe_vault_path(&vault.path, &rel)?;
    write_atomic_no_follow(&abs, bytes)?;
    Ok((clean_name, abs))
}

pub fn sanitize_note_filename(name: &str) -> String {
    name.trim()
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\' => '-',
            _ => c,
        })
        .collect::<String>()
        .trim()
        .to_string()
}

/// Obsidian link syntax: a `[[name]]` link cannot reach a note whose file name contains one.
const LINK_SYNTAX_CHARS: [char; 4] = ['[', ']', '#', '^'];

/// File name for a new note: `leaf` with OS-forbidden characters and link syntax replaced by `_`.
pub(crate) fn new_note_leaf(leaf: &str) -> String {
    bitefoundry_runtime::sanitize_filename_with_extra_forbidden(
        leaf,
        "Untitled",
        &LINK_SYNTAX_CHARS,
    )
}

fn sanitize_attachment_filename(name: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("attachment.bin");
    let cleaned = sanitize_note_filename(base);
    if cleaned.is_empty() {
        "attachment.bin".to_string()
    } else {
        cleaned
    }
}

/// Resolves a user-supplied note identifier (exact rel_path, suffix path, stem/title, or alias)
/// against a list of paths without stripping `#` as a wikilink heading separator.
pub fn resolve_note_identifier(
    input: &str,
    all_rel_paths: &[String],
    aliases_by_path: &HashMap<String, Vec<String>>,
) -> Result<String> {
    let mut candidates = note_identifier_candidates(input, all_rel_paths, aliases_by_path);
    match candidates.len() {
        0 => {
            Err(CodedError::new("not_found", format!("Note not found in vault: '{input}'")).into())
        }
        1 => Ok(candidates.remove(0)),
        n => {
            let preview_candidates: Vec<String> = candidates.iter().take(10).cloned().collect();
            let preview = if n > 10 {
                format!("{}, +{} more", preview_candidates.join(", "), n - 10)
            } else {
                preview_candidates.join(", ")
            };
            Err(CodedError::with_candidates(
                "ambiguous",
                format!(
                    "Ambiguous note reference '{input}': {n} notes match ({preview}). Use a vault-relative path."
                ),
                preview_candidates,
            )
            .into())
        }
    }
}

fn normalize_note_identifier(input: &str) -> String {
    let normalized = input.trim().replace('\\', "/");
    let mut raw = normalized.as_str();
    while let Some(rest) = raw.strip_prefix("./") {
        raw = rest;
    }
    raw.trim_start_matches('/').to_string()
}

/// Every [`note_name_key`] or alias a note matching `input` can have: paths end in the input's
/// file name (with or without `.md`), titles and aliases equal it. A `.Md` note's title keeps
/// its extension, so its key is the input minus one more `.md`.
pub(crate) fn note_identifier_keys(input: &str) -> HashSet<String> {
    let raw_lower = normalize_note_identifier(input).to_ascii_lowercase();
    let needle = raw_lower.strip_suffix(".md").unwrap_or(&raw_lower);
    let mut keys = HashSet::from([
        note_name_key(&raw_lower),
        note_name_key(&format!("{raw_lower}.md")),
        needle.to_string(),
    ]);
    if let Some(stem) = needle.strip_suffix(".md") {
        keys.insert(stem.to_string());
    }
    keys
}

/// Candidates from the first stage that matches anything, sorted. One entry means resolved.
fn note_identifier_candidates(
    input: &str,
    all_rel_paths: &[String],
    aliases_by_path: &HashMap<String, Vec<String>>,
) -> Vec<String> {
    let normalized = normalize_note_identifier(input);
    let raw = normalized.as_str();
    if raw.is_empty() {
        return Vec::new();
    }

    let raw_lower = raw.to_ascii_lowercase();
    let has_md_ext = raw_lower.ends_with(".md");
    let raw_with_md = if has_md_ext {
        raw_lower.clone()
    } else {
        format!("{raw_lower}.md")
    };
    let raw_exact_with_md = format!("{raw}.md");

    // 1a. Exact relative path match (byte-for-byte; exact input wins over input + ".md")
    if let Some(exact) = all_rel_paths.iter().find(|p| p.as_str() == raw) {
        return vec![exact.clone()];
    }
    if let Some(exact) = all_rel_paths
        .iter()
        .find(|p| p.as_str() == raw_exact_with_md)
    {
        return vec![exact.clone()];
    }

    // 1b. Exact relative path match (case-insensitive)
    let mut exact_ci: Vec<String> = all_rel_paths
        .iter()
        .filter(|p| {
            let low = p.to_ascii_lowercase();
            low == raw_lower || low == raw_with_md
        })
        .cloned()
        .collect();
    if !exact_ci.is_empty() {
        exact_ci.sort();
        exact_ci.dedup();
        return exact_ci;
    }

    // 2. Suffix path match (e.g. `Projects/RFC` -> `Work/Projects/RFC.md`)
    let suffix_needle = format!("/{raw_with_md}");
    let mut suffix_matches: Vec<String> = all_rel_paths
        .iter()
        .filter(|p| p.to_ascii_lowercase().ends_with(&suffix_needle))
        .cloned()
        .collect();
    if !suffix_matches.is_empty() {
        suffix_matches.sort();
        suffix_matches.dedup();
        return suffix_matches;
    }

    // 3. Stem / title match
    let stem_needle = raw_lower.strip_suffix(".md").unwrap_or(&raw_lower);
    let mut stem_matches: Vec<String> = all_rel_paths
        .iter()
        .filter(|p| title_from_rel_path(p).to_ascii_lowercase() == stem_needle)
        .cloned()
        .collect();
    if !stem_matches.is_empty() {
        stem_matches.sort();
        stem_matches.dedup();
        return stem_matches;
    }

    // 4. Frontmatter alias match (skip when caller passed an explicit `.md` path literal)
    if !has_md_ext {
        let mut alias_matches: Vec<String> = aliases_by_path
            .iter()
            .filter(|(_, aliases)| {
                aliases
                    .iter()
                    .any(|a| a.trim().eq_ignore_ascii_case(stem_needle))
            })
            .map(|(rel_path, _)| rel_path.clone())
            .collect();
        if !alias_matches.is_empty() {
            alias_matches.sort();
            alias_matches.dedup();
            return alias_matches;
        }
    }

    Vec::new()
}
