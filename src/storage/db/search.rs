//! Full-text FTS5 trigram search and `< 3`-char substring LIKE fallback
//! backed by [`bitefoundry_sqlite`].

use std::fmt::Write as _;

use anyhow::Result;
use bitefoundry_sqlite::{
    build_contextual_snippet, contains_cjk, should_use_like_fallback, FtsTokenizer,
};
use rusqlite::{params_from_iter, types::Value, Connection};

pub(super) use bitefoundry_sqlite::escape_like as escape_like_pattern;

use super::{notes::load_tags_for_note, Storage};
use crate::models::{SearchHit, SearchPage};

impl Storage {
    /// Full-text search via SQLite FTS5 (`trigram` tokenizer), falling back to a `LIKE`
    /// scan only when a query contains `< 3`-char tokens (or when FTS5 yields no hits).
    pub fn search_notes(
        &self,
        vault_id: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        let limit = limit.clamp(1, 200);
        self.search_notes_fetch(vault_id, query, limit)
    }

    /// Bounded full-text search reporting the applied limit (1..=200) and whether more matches exist.
    pub fn search_notes_page(
        &self,
        vault_id: &str,
        query: &str,
        limit: usize,
    ) -> Result<SearchPage> {
        let applied = limit.clamp(1, 200);
        let mut hits = self.search_notes_fetch(vault_id, query, applied + 1)?;
        let has_more = hits.len() > applied;
        if has_more {
            hits.truncate(applied);
        }
        Ok(SearchPage {
            limit: applied,
            hits,
            has_more,
        })
    }

    fn search_notes_fetch(
        &self,
        vault_id: &str,
        query: &str,
        fetch: usize,
    ) -> Result<Vec<SearchHit>> {
        let conn = self.read_conn()?;
        let parsed = ParsedQuery::parse(query);
        if let Some((fts_query, groups)) = parsed.fts_terms(self.fts_tokenizer) {
            let is_cjk = contains_cjk(query);
            if let Ok(hits) =
                run_fts5_search(&conn, vault_id, &parsed, &fts_query, &groups, is_cjk, fetch)
            {
                if !hits.is_empty() {
                    return Ok(hits);
                }
            }
        }

        // Fallback (and empty/filter-only queries): case-insensitive LIKE over title,
        // rel_path, aliases, tags, body_plain with the same filters.
        run_like_search(&conn, vault_id, &parsed, fetch)
    }
}

pub fn should_use_short_cjk_like(query: &str) -> bool {
    should_use_like_fallback(query, FtsTokenizer::Unicode61)
}

/// Flat search query: terms are ANDed, an uppercase `OR` starts a new group, and
/// `tag:`, `path:` and `-` exclusions filter every group.
#[derive(Default)]
struct ParsedQuery {
    or_groups: Vec<Vec<String>>,
    exclude_terms: Vec<String>,
    tags: Vec<String>,
    exclude_tags: Vec<String>,
    paths: Vec<String>,
    exclude_paths: Vec<String>,
}

impl ParsedQuery {
    fn parse(raw: &str) -> Self {
        let mut q = Self::default();
        let mut group = Vec::new();
        for (token, quoted) in split_query(raw) {
            if !quoted && token == "OR" {
                if !group.is_empty() {
                    q.or_groups.push(std::mem::take(&mut group));
                }
                continue;
            }
            let (negated, body) = match token.strip_prefix('-') {
                Some(rest) if !quoted && !rest.is_empty() => (true, rest),
                _ => (false, token.as_str()),
            };
            // ASCII-only, like SQLite's `LOWER` and `LIKE` that the filters run against.
            let lower = body.to_ascii_lowercase();
            let (list, value) = match (lower.strip_prefix("tag:"), lower.strip_prefix("path:")) {
                (Some(tag), _) if !quoted => {
                    let list = if negated {
                        &mut q.exclude_tags
                    } else {
                        &mut q.tags
                    };
                    (list, tag.trim_start_matches('#').to_string())
                }
                (_, Some(path)) if !quoted => {
                    let list = if negated {
                        &mut q.exclude_paths
                    } else {
                        &mut q.paths
                    };
                    (list, path.replace('\\', "/"))
                }
                _ if negated => (&mut q.exclude_terms, lower.clone()),
                _ => (&mut group, body.to_string()),
            };
            if !value.is_empty() {
                list.push(value);
            }
        }
        if !group.is_empty() {
            q.or_groups.push(group);
        }
        q
    }

    /// FTS5 `MATCH` expression (every term quoted, so punctuation is never FTS5 syntax) and
    /// lowercase per-group tokens for ranking, or `None` when a term needs the `LIKE` path.
    fn fts_terms(&self, tokenizer: FtsTokenizer) -> Option<(String, Vec<Vec<String>>)> {
        let mut exprs = Vec::new();
        let mut groups = Vec::new();
        for group in &self.or_groups {
            let tokens: Vec<&str> = group
                .iter()
                .map(|t| t.trim_matches(|c: char| !c.is_alphanumeric() && !"_-/".contains(c)))
                .collect();
            if tokens
                .iter()
                .any(|t| t.is_empty() || should_use_like_fallback(t, tokenizer))
            {
                return None;
            }
            let quoted: Vec<String> = tokens.iter().map(|t| format!("\"{t}\"")).collect();
            exprs.push(format!("({})", quoted.join(" ")));
            groups.push(tokens.iter().map(|t| t.to_lowercase()).collect());
        }
        (!exprs.is_empty()).then(|| (exprs.join(" OR "), groups))
    }

    /// SQL conditions on `notes n` shared by the FTS5 and `LIKE` paths.
    fn filter_sql(&self, p: &mut SqlParams) -> String {
        let mut sql = String::new();
        for (tags, not) in [(&self.tags, ""), (&self.exclude_tags, "NOT ")] {
            for tag in tags {
                let exact = p.bind(tag.clone());
                let nested = p.bind(format!("{}/%", escape_like_pattern(tag)));
                let _ = write!(
                    sql,
                    " AND {not}EXISTS (SELECT 1 FROM tags t WHERE t.vault_id = n.vault_id \
                     AND t.note_path = n.rel_path \
                     AND (LOWER(t.tag) = {exact} OR LOWER(t.tag) LIKE {nested} ESCAPE '\\'))"
                );
            }
        }
        for (paths, not) in [(&self.paths, ""), (&self.exclude_paths, "NOT ")] {
            for path in paths {
                let k = p.bind(format!("%{}%", escape_like_pattern(path)));
                let _ = write!(sql, " AND LOWER(n.rel_path) {not}LIKE {k} ESCAPE '\\'");
            }
        }
        for term in &self.exclude_terms {
            let _ = write!(sql, " AND NOT {}", text_match_sql(p, term));
        }
        sql
    }
}

/// Splits on whitespace outside double quotes; quotes are dropped. The flag marks tokens
/// that start with a quote, which are always literal text (`"OR"`, `"-x"`, `"tag:x"`).
fn split_query(raw: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut quoted, mut in_quote) = (false, false);
    for ch in raw.chars() {
        match ch {
            '"' => {
                quoted |= cur.is_empty() && !in_quote;
                in_quote = !in_quote;
            }
            '\0' => {}
            c if c.is_whitespace() && !in_quote => {
                if !cur.is_empty() {
                    out.push((std::mem::take(&mut cur), quoted));
                }
                quoted = false;
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push((cur, quoted));
    }
    out
}

/// Numbered SQL parameters; `?1` is always the vault id.
struct SqlParams(Vec<Value>);

impl SqlParams {
    fn new(vault_id: &str) -> Self {
        Self(vec![Value::Text(vault_id.to_string())])
    }

    fn bind(&mut self, value: impl Into<Value>) -> String {
        self.0.push(value.into());
        format!("?{}", self.0.len())
    }
}

/// Case-insensitive substring match of `term` in title, path, aliases, body, or a tag.
fn text_match_sql(p: &mut SqlParams, term: &str) -> String {
    let k = p.bind(format!(
        "%{}%",
        escape_like_pattern(&term.to_ascii_lowercase())
    ));
    format!(
        "(LOWER(n.title) LIKE {k} ESCAPE '\\' OR LOWER(n.rel_path) LIKE {k} ESCAPE '\\' \
         OR LOWER(n.aliases_json) LIKE {k} ESCAPE '\\' OR LOWER(n.body_plain) LIKE {k} ESCAPE '\\' \
         OR EXISTS (SELECT 1 FROM tags t WHERE t.vault_id = n.vault_id \
         AND t.note_path = n.rel_path AND LOWER(t.tag) LIKE {k} ESCAPE '\\'))"
    )
}

/// Returns `true` if `haystack` contains `needle_lower` starting at a word boundary
/// (start of string or preceded by a non-alphanumeric character).
fn contains_at_word_boundary(haystack_lower: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    let mut start = 0;
    while let Some(rel) = haystack_lower[start..].find(needle_lower) {
        let abs = start + rel;
        let prev_ok = haystack_lower[..abs]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
        if prev_ok {
            return true;
        }
        let step = haystack_lower[abs..]
            .chars()
            .next()
            .map_or(1, char::len_utf8);
        start = abs + step;
    }
    false
}

fn row_matches_word_boundaries(
    groups_lower: &[Vec<String>],
    title: &str,
    rel_path: &str,
    aliases_json: &str,
    tags: &[String],
    body_plain: &str,
) -> bool {
    let title_low = title.to_lowercase();
    let rp_low = rel_path.to_lowercase();
    let aliases_low = aliases_json.to_lowercase();
    let body_low = body_plain.to_lowercase();
    groups_lower.iter().any(|group| {
        group.iter().all(|tok| {
            contains_at_word_boundary(&title_low, tok)
                || contains_at_word_boundary(&rp_low, tok)
                || contains_at_word_boundary(&aliases_low, tok)
                || contains_at_word_boundary(&body_low, tok)
                || tags
                    .iter()
                    .any(|t| contains_at_word_boundary(&t.to_lowercase(), tok))
        })
    })
}

fn run_fts5_search(
    conn: &Connection,
    vault_id: &str,
    parsed: &ParsedQuery,
    fts_query: &str,
    groups_lower: &[Vec<String>],
    is_cjk: bool,
    limit: usize,
) -> Result<Vec<SearchHit>> {
    // Over-fetch slightly so word-boundary ranking/filtering never truncates exact hits prematurely.
    let candidate_limit = limit.saturating_mul(4).clamp(limit, 400);
    let mut p = SqlParams::new(vault_id);
    let matcher = p.bind(fts_query.to_string());
    let filters = parsed.filter_sql(&mut p);
    let lim = p.bind(candidate_limit as i64);
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT f.rel_path, n.title, n.folder,
                snippet(notes_fts, 6, '[', ']', '...', 14) AS snip,
                n.word_count, n.mtime_ms, n.aliases_json, n.body_plain
         FROM notes_fts f
         JOIN notes n ON n.rowid = f.rowid
         WHERE f.vault_id = ?1 AND notes_fts MATCH {matcher}{filters}
         ORDER BY bm25(notes_fts, 0.0, 0.0, 6.0, 2.0, 4.0, 3.0, 1.0) ASC, f.rel_path ASC
         LIMIT {lim}"
    ))?;
    struct FtsCandidateRow {
        rel_path: String,
        title: String,
        folder: String,
        snippet: String,
        word_count: usize,
        mtime_ms: i64,
        aliases_json: String,
        body_plain: String,
    }

    let raw_rows: Vec<FtsCandidateRow> = stmt
        .query_map(params_from_iter(&p.0), |r| {
            Ok(FtsCandidateRow {
                rel_path: r.get(0)?,
                title: r.get(1)?,
                folder: r.get(2)?,
                snippet: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                word_count: r.get::<_, i64>(4)?.max(0) as usize,
                mtime_ms: r.get(5)?,
                aliases_json: r.get(6)?,
                body_plain: r.get(7)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    if raw_rows.is_empty() {
        return Ok(Vec::new());
    }

    let mut boundary_hits = Vec::new();
    let mut substring_hits = Vec::new();

    for FtsCandidateRow {
        rel_path,
        title,
        folder,
        snippet,
        word_count,
        mtime_ms,
        aliases_json,
        body_plain,
    } in raw_rows
    {
        let tags = load_tags_for_note(conn, vault_id, &rel_path)?;
        let is_boundary = row_matches_word_boundaries(
            groups_lower,
            &title,
            &rel_path,
            &aliases_json,
            &tags,
            &body_plain,
        );
        let hit = SearchHit {
            rel_path,
            title,
            folder,
            snippet: snippet.replace('\n', " "),
            tags,
            word_count,
            mtime_ms,
        };
        if is_boundary {
            boundary_hits.push(hit);
        } else {
            substring_hits.push(hit);
        }
    }

    if is_cjk {
        // CJK keeps word-boundary matches ranked first, followed by mid-word substring matches
        // (e.g. `회의록 작성` before `주간회의록`, both via O(log N) trigram index).
        boundary_hits.extend(substring_hits);
        boundary_hits.truncate(limit);
        Ok(boundary_hits)
    } else if !boundary_hits.is_empty() {
        // Non-CJK preserves word-prefix FTS semantics when boundary matches exist
        // (e.g. `meeting` matches `meeting notes` without pulling in `premeeting`).
        boundary_hits.truncate(limit);
        Ok(boundary_hits)
    } else {
        substring_hits.truncate(limit);
        Ok(substring_hits)
    }
}

fn run_like_search(
    conn: &Connection,
    vault_id: &str,
    parsed: &ParsedQuery,
    limit: usize,
) -> Result<Vec<SearchHit>> {
    let mut p = SqlParams::new(vault_id);
    let groups: Vec<String> = parsed
        .or_groups
        .iter()
        .map(|g| {
            let terms: Vec<String> = g.iter().map(|t| text_match_sql(&mut p, t)).collect();
            format!("({})", terms.join(" AND "))
        })
        .collect();
    let (text, order) = if groups.is_empty() {
        (
            String::new(),
            "LOWER(n.folder) ASC, LOWER(n.title) ASC, n.rel_path ASC",
        )
    } else {
        // `?2` is the first term's pattern, so its title matches rank first.
        (
            format!(" AND ({})", groups.join(" OR ")),
            "CASE WHEN LOWER(n.title) LIKE ?2 ESCAPE '\\' THEN 0 ELSE 1 END, n.mtime_ms DESC, n.rel_path ASC",
        )
    };
    let filters = parsed.filter_sql(&mut p);
    let lim = p.bind(limit as i64);
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT n.rel_path, n.title, n.folder, n.body_plain, n.word_count, n.mtime_ms
         FROM notes n
         WHERE n.vault_id = ?1{text}{filters}
         ORDER BY {order}
         LIMIT {lim}"
    ))?;
    let first_term = parsed.or_groups.first().and_then(|g| g.first());
    let rows: Vec<(String, String, String, String, usize, i64)> = stmt
        .query_map(params_from_iter(&p.0), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?.max(0) as usize,
                r.get::<_, i64>(5)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    let mut out = Vec::with_capacity(rows.len());
    for (rel_path, title, folder, body_plain, word_count, mtime_ms) in rows {
        let snippet = first_term.map_or_else(String::new, |term| {
            extract_context_snippet(&body_plain, term)
                .unwrap_or_else(|| first_line_preview(&body_plain, 96))
        });
        let tags = load_tags_for_note(conn, vault_id, &rel_path)?;
        out.push(SearchHit {
            tags,
            rel_path,
            title,
            folder,
            snippet,
            word_count,
            mtime_ms,
        });
    }
    Ok(out)
}

pub(super) fn extract_context_snippet(body: &str, needle: &str) -> Option<String> {
    let needle_low = needle.trim().to_lowercase();
    if needle_low.is_empty() {
        return None;
    }
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.to_lowercase().contains(&needle_low) {
            return Some(build_contextual_snippet(trimmed, "", 110));
        }
    }
    None
}

pub(super) fn first_line_preview(body: &str, max_chars: usize) -> String {
    body.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| build_contextual_snippet(l, "", max_chars))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::ParsedQuery;

    #[test]
    fn search_dsl_parses_flat_query() {
        let q = ParsedQuery::parse(
            "a b OR c -d tag:#Rust -tag:x path:Daily -path:y \"e f\" \"OR\" or -\"g h\"",
        );
        let words = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            q.or_groups,
            [words(&["a", "b"]), words(&["c", "e f", "OR", "or"])]
        );
        assert_eq!(q.exclude_terms, words(&["d", "g h"]));
        assert_eq!((q.tags, q.exclude_tags), (words(&["rust"]), words(&["x"])));
        assert_eq!(
            (q.paths, q.exclude_paths),
            (words(&["daily"]), words(&["y"]))
        );
    }
}
