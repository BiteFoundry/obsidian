use std::collections::HashMap;

use super::resolve::{decode_markdown_link_path, has_uri_scheme, normalize_vault_rel_path};
use super::scan::{folder_from_rel_path, title_from_rel_path};
use crate::vault::parser::is_image_target;
/// Obsidian-style case-insensitive shortest-path wikilink resolver (also checks frontmatter aliases).
pub fn resolve_wikilink_target(
    target_raw: &str,
    all_rel_paths: &[String],
    aliases_by_path: &HashMap<String, Vec<String>>,
) -> Option<String> {
    let raw = wikilink_note_target(target_raw);
    let raw = raw.trim_start_matches('/');
    if raw.is_empty() || is_image_target(raw) {
        return None;
    }

    let raw_lower = raw.to_ascii_lowercase();
    let raw_with_md = if raw_lower.ends_with(".md") {
        raw_lower.clone()
    } else {
        format!("{raw_lower}.md")
    };

    // 1. Exact relative path match (case-insensitive)
    if let Some(exact) = all_rel_paths
        .iter()
        .find(|p| p.to_ascii_lowercase() == raw_with_md || p.to_ascii_lowercase() == raw_lower)
    {
        return Some(exact.clone());
    }

    // 2. Suffix path match (e.g. `Projects/RFC` -> `Work/Projects/RFC.md`), shortest path wins
    let suffix_needle = format!("/{raw_with_md}");
    let mut suffix_matches: Vec<&String> = all_rel_paths
        .iter()
        .filter(|p| p.to_ascii_lowercase().ends_with(&suffix_needle))
        .collect();
    if !suffix_matches.is_empty() {
        suffix_matches.sort_by_key(|p| (p.matches('/').count(), p.len()));
        return Some(suffix_matches[0].clone());
    }

    // 3. Stem / title match (shortest path wins)
    let stem_needle = raw_lower.strip_suffix(".md").unwrap_or(&raw_lower);
    let mut stem_matches: Vec<&String> = all_rel_paths
        .iter()
        .filter(|p| title_from_rel_path(p).to_ascii_lowercase() == stem_needle)
        .collect();
    if !stem_matches.is_empty() {
        stem_matches.sort_by_key(|p| (p.matches('/').count(), p.len()));
        return Some(stem_matches[0].clone());
    }

    // 4. Frontmatter alias match
    for (rel_path, aliases) in aliases_by_path {
        if aliases
            .iter()
            .any(|a| a.trim().eq_ignore_ascii_case(stem_needle))
        {
            return Some(rel_path.clone());
        }
    }

    None
}

fn wikilink_note_target(raw: &str) -> String {
    raw.split('#')
        .next()
        .unwrap_or(raw)
        .trim()
        .replace('\\', "/")
}

/// Key every note lookup goes through: the file name, ASCII-lower-cased, without `.md`
/// (`Notes/Plan.Md` keys as `plan`). A link or note reference can only match notes whose key
/// or alias equals its own key.
pub(crate) fn note_name_key(rel_path: &str) -> String {
    let name = rel_path
        .rsplit('/')
        .next()
        .unwrap_or(rel_path)
        .to_ascii_lowercase();
    match name.strip_suffix(".md") {
        Some(stem) => stem.to_string(),
        None => name,
    }
}

/// The lower-cased `.md` path a wikilink looks up, or `None` when it never names a note.
fn wikilink_lookup_target(target_raw: &str) -> Option<String> {
    let raw = wikilink_note_target(target_raw);
    if raw.is_empty() || is_image_target(&raw) {
        return None;
    }
    let target = raw.to_ascii_lowercase();
    Some(if target.ends_with(".md") {
        target
    } else {
        format!("{target}.md")
    })
}

/// [`note_name_key`] of the notes a wikilink can resolve to.
pub(crate) fn wikilink_target_key(target_raw: &str) -> Option<String> {
    wikilink_lookup_target(target_raw).map(|target| note_name_key(&target))
}

/// The decoded path a local Markdown link looks up, or `None` for URLs and images.
fn markdown_lookup_path(path_raw: &str) -> Option<String> {
    if path_raw.is_empty() || path_raw.starts_with("//") || has_uri_scheme(path_raw) {
        return None;
    }
    let decoded = decode_markdown_link_path(path_raw)?;
    (!decoded.is_empty()
        && !decoded.starts_with("//")
        && !has_uri_scheme(&decoded)
        && !is_image_target(&decoded))
    .then_some(decoded)
}

/// [`note_name_key`] of the notes a local Markdown link can resolve to.
pub(crate) fn markdown_target_key(path_raw: &str) -> Option<String> {
    markdown_lookup_path(path_raw).map(|path| note_name_key(&path))
}

/// Matches of the stage that decides a wikilink target, sorted. Exactly one entry means resolved.
pub(crate) fn wikilink_candidates_from_source(
    target_raw: &str,
    source_rel: &str,
    paths: &[String],
    aliases: &HashMap<String, Vec<String>>,
) -> Vec<String> {
    let Some(target) = wikilink_lookup_target(target_raw) else {
        return Vec::new();
    };
    let collect_sorted = |iter: &mut dyn Iterator<Item = &String>| -> Vec<String> {
        let mut found: Vec<String> = iter.cloned().collect();
        found.sort();
        found.dedup();
        found
    };
    let exact_all = |path: &str| -> Vec<String> {
        let mut found: Vec<String> = paths
            .iter()
            .filter(|p| p.eq_ignore_ascii_case(path))
            .cloned()
            .collect();
        found.sort();
        found.dedup();
        found
    };
    let source_folder = source_rel.rsplit_once('/').map_or("", |(folder, _)| folder);

    if let Some(rooted) = target.strip_prefix('/') {
        let Some(normalized) = normalize_vault_rel_path("", rooted) else {
            return Vec::new();
        };
        return exact_all(&normalized);
    }
    if target.starts_with("./") || target.starts_with("../") {
        let mut components: Vec<_> = source_folder.split('/').filter(|s| !s.is_empty()).collect();
        for component in target.split('/') {
            match component {
                "." | "" => {}
                ".." => {
                    if components.pop().is_none() {
                        return Vec::new();
                    }
                }
                _ => components.push(component),
            }
        }
        return exact_all(&components.join("/"));
    }
    if target.contains('/') {
        let exact = exact_all(&target);
        if exact.len() == 1 {
            return exact;
        }
        let suffix = format!("/{target}");
        let suffix_matches = collect_sorted(
            &mut paths
                .iter()
                .filter(|p| p.to_ascii_lowercase().ends_with(&suffix)),
        );
        if !suffix_matches.is_empty() {
            return suffix_matches;
        }
        return exact;
    }

    let local = if source_folder.is_empty() {
        target.clone()
    } else {
        format!("{source_folder}/{target}")
    };
    let local_exact = exact_all(&local);
    if local_exact.len() == 1 {
        return local_exact;
    }

    let by_filename = collect_sorted(&mut paths.iter().filter(|p| {
        p.rsplit('/')
            .next()
            .is_some_and(|filename| filename.eq_ignore_ascii_case(&target))
    }));
    if !by_filename.is_empty() {
        return by_filename;
    }

    let stem = target.strip_suffix(".md").unwrap_or(&target);
    collect_sorted(&mut aliases.iter().filter_map(|(path, names)| {
        names
            .iter()
            .any(|name| name.trim().eq_ignore_ascii_case(stem))
            .then_some(path)
    }))
}

/// Resolves a wikilink target relative to `source_rel`.
///
/// Rules:
/// - `/...` resolves from the vault root
/// - `./...` and `../...` resolve relative to `source_rel`'s folder
/// - paths with `/` match exact vault relative path, then a unique suffix match
/// - bare names check same-folder exact filename -> unique filename across vault -> unique alias
///
/// Ambiguous multi-candidate matches return `None` (unresolved).
pub fn resolve_wikilink_from_source(
    target_raw: &str,
    source_rel: &str,
    paths: &[String],
    aliases: &HashMap<String, Vec<String>>,
) -> Option<String> {
    let mut found = wikilink_candidates_from_source(target_raw, source_rel, paths, aliases);
    (found.len() == 1).then(|| found.remove(0))
}

/// Precomputed O(1) lookup tables for resolving wikilinks and local Markdown links across a vault
/// without scanning all note paths on every link.
pub(crate) struct VaultLinkIndex {
    by_exact_lower: HashMap<String, Vec<String>>,
    by_filename_lower: HashMap<String, Vec<String>>,
    by_alias_lower: HashMap<String, Vec<String>>,
}

impl VaultLinkIndex {
    pub(crate) fn build(paths: &[String], aliases: &HashMap<String, Vec<String>>) -> Self {
        let mut by_exact_lower: HashMap<String, Vec<String>> = HashMap::with_capacity(paths.len());
        let mut by_filename_lower: HashMap<String, Vec<String>> =
            HashMap::with_capacity(paths.len());
        for p in paths {
            let low = p.to_ascii_lowercase();
            by_exact_lower.entry(low).or_default().push(p.clone());
            let fname_low = p.rsplit('/').next().unwrap_or(p).to_ascii_lowercase();
            by_filename_lower
                .entry(fname_low)
                .or_default()
                .push(p.clone());
        }
        for list in by_exact_lower.values_mut() {
            if list.len() > 1 {
                list.sort();
                list.dedup();
            }
        }
        for list in by_filename_lower.values_mut() {
            if list.len() > 1 {
                list.sort();
                list.dedup();
            }
        }

        let mut by_alias_lower: HashMap<String, Vec<String>> = HashMap::new();
        for (path, names) in aliases {
            for name in names {
                let key = name.trim().to_ascii_lowercase();
                if !key.is_empty() {
                    by_alias_lower.entry(key).or_default().push(path.clone());
                }
            }
        }
        for list in by_alias_lower.values_mut() {
            if list.len() > 1 {
                list.sort();
                list.dedup();
            }
        }

        Self {
            by_exact_lower,
            by_filename_lower,
            by_alias_lower,
        }
    }

    fn exact_all(&self, path_lower: &str) -> Vec<String> {
        self.by_exact_lower
            .get(path_lower)
            .cloned()
            .unwrap_or_default()
    }

    fn exact_unique(&self, path_candidate: &str) -> Option<String> {
        let low = path_candidate.to_ascii_lowercase();
        let matches = self.by_exact_lower.get(&low)?;
        (matches.len() == 1).then(|| matches[0].clone())
    }

    /// Indexed equivalent of [`wikilink_candidates_from_source`]: O(1) for exact, relative,
    /// same-folder, bare filename, and alias lookups, and O(same-filename count) for suffix paths.
    pub(crate) fn wikilink_candidates(&self, target_raw: &str, source_rel: &str) -> Vec<String> {
        let Some(target) = wikilink_lookup_target(target_raw) else {
            return Vec::new();
        };
        let source_folder = source_rel
            .rsplit_once('/')
            .map_or("", |(folder, _)| folder)
            .to_ascii_lowercase();

        if let Some(rooted) = target.strip_prefix('/') {
            let Some(normalized) = normalize_vault_rel_path("", rooted) else {
                return Vec::new();
            };
            return self.exact_all(&normalized);
        }
        if target.starts_with("./") || target.starts_with("../") {
            let mut components: Vec<&str> =
                source_folder.split('/').filter(|s| !s.is_empty()).collect();
            for component in target.split('/') {
                match component {
                    "." | "" => {}
                    ".." => {
                        if components.pop().is_none() {
                            return Vec::new();
                        }
                    }
                    _ => components.push(component),
                }
            }
            return self.exact_all(&components.join("/"));
        }
        if target.contains('/') {
            let exact = self.exact_all(&target);
            if exact.len() == 1 {
                return exact;
            }
            let suffix = format!("/{target}");
            let fname = target.rsplit('/').next().unwrap_or(&target);
            if let Some(same_name) = self.by_filename_lower.get(fname) {
                let suffix_matches: Vec<String> = same_name
                    .iter()
                    .filter(|p| p.to_ascii_lowercase().ends_with(&suffix))
                    .cloned()
                    .collect();
                if !suffix_matches.is_empty() {
                    return suffix_matches;
                }
            }
            return exact;
        }

        let local = if source_folder.is_empty() {
            target.clone()
        } else {
            format!("{source_folder}/{target}")
        };
        let local_exact = self.exact_all(&local);
        if local_exact.len() == 1 {
            return local_exact;
        }

        if let Some(by_filename) = self.by_filename_lower.get(&target) {
            if !by_filename.is_empty() {
                return by_filename.clone();
            }
        }

        let stem = target.strip_suffix(".md").unwrap_or(&target);
        self.by_alias_lower.get(stem).cloned().unwrap_or_default()
    }

    pub(crate) fn resolve_wikilink(&self, target_raw: &str, source_rel: &str) -> Option<String> {
        let mut found = self.wikilink_candidates(target_raw, source_rel);
        (found.len() == 1).then(|| found.remove(0))
    }

    pub(crate) fn resolve_markdown_link(&self, path_raw: &str, source_rel: &str) -> Option<String> {
        let decoded = markdown_lookup_path(path_raw)?;
        let match_path = |candidate: &str| -> Option<String> {
            let with_md = if candidate.to_ascii_lowercase().ends_with(".md") {
                candidate.to_owned()
            } else {
                format!("{candidate}.md")
            };
            self.exact_unique(&with_md)
        };

        let source_folder = folder_from_rel_path(source_rel);

        if let Some(rooted) = decoded.strip_prefix('/') {
            let normalized = normalize_vault_rel_path("", rooted)?;
            return match_path(&normalized);
        }
        if decoded.starts_with("./") || decoded.starts_with("../") {
            let normalized = normalize_vault_rel_path(&source_folder, &decoded)?;
            return match_path(&normalized);
        }

        if let Some(normalized) = normalize_vault_rel_path(&source_folder, &decoded) {
            if let Some(found) = match_path(&normalized) {
                return Some(found);
            }
        }
        if !source_folder.is_empty() {
            if let Some(normalized) = normalize_vault_rel_path("", &decoded) {
                return match_path(&normalized);
            }
        }
        None
    }
}

pub(super) fn resolve_move_wikilink_target(
    target_raw: &str,
    source_rel: &str,
    paths: &[String],
    aliases: &HashMap<String, Vec<String>>,
) -> Option<String> {
    resolve_wikilink_from_source(target_raw, source_rel, paths, aliases)
}
