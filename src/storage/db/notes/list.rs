use std::collections::BTreeMap;

use anyhow::Result;
use rusqlite::{params, Connection};

use super::super::{search::escape_like_pattern, Storage};
use super::queries::{
    load_degree_maps, load_tags_map, map_note_row, normalize_folder_filter, parse_note_cursor,
    RawNoteRow,
};
use crate::models::{ListPage, NoteSummary};

impl Storage {
    /// Lists all indexed notes in a vault, optionally filtered by folder prefix.
    pub fn list_notes(&self, vault_id: &str, folder: Option<&str>) -> Result<Vec<NoteSummary>> {
        self.list_notes_inner(vault_id, folder, true)
    }

    /// TUI note list: `list_notes(vault_id, None)` with `frontmatter` left empty instead of
    /// parsing every note's `frontmatter_json` (the TUI reads frontmatter from the note detail).
    pub fn list_notes_without_frontmatter(&self, vault_id: &str) -> Result<Vec<NoteSummary>> {
        self.list_notes_inner(vault_id, None, false)
    }

    fn list_notes_inner(
        &self,
        vault_id: &str,
        folder: Option<&str>,
        parse_frontmatter: bool,
    ) -> Result<Vec<NoteSummary>> {
        let conn = self.read_conn()?;
        let tags_map = load_tags_map(&conn, vault_id)?;
        let (in_counts, out_counts) = load_degree_maps(&conn, vault_id)?;
        let folder_norm = normalize_folder_filter(folder);

        let raw_rows: Vec<RawNoteRow> = if let Some(ref flt) = folder_norm {
            let prefix_like = format!("{}/%", escape_like_pattern(flt));
            let mut stmt = conn.prepare_cached(
                "SELECT rel_path, title, folder, frontmatter_json, aliases_json, word_count,
                            mtime_ms, size_bytes, is_bookmarked
                     FROM notes
                     WHERE vault_id = ?1
                       AND (LOWER(folder) = ?2 OR LOWER(folder) LIKE ?3 ESCAPE '\\')
                     ORDER BY LOWER(folder) ASC, LOWER(title) ASC, rel_path ASC",
            )?;
            let rows = stmt.query_map(params![vault_id, flt, prefix_like], map_note_row)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        } else {
            let mut stmt = conn.prepare_cached(
                "SELECT rel_path, title, folder, frontmatter_json, aliases_json, word_count,
                            mtime_ms, size_bytes, is_bookmarked
                     FROM notes
                     WHERE vault_id = ?1
                     ORDER BY LOWER(folder) ASC, LOWER(title) ASC, rel_path ASC",
            )?;
            let rows = stmt.query_map(params![vault_id], map_note_row)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };

        let mut out = Vec::with_capacity(raw_rows.len());
        for (
            rel_path,
            title,
            folder_val,
            fm_json,
            aliases_json,
            word_count,
            mtime_ms,
            size_bytes,
            is_bookmarked,
        ) in raw_rows
        {
            let frontmatter: BTreeMap<String, serde_json::Value> =
                if !parse_frontmatter || fm_json == "{}" {
                    BTreeMap::new()
                } else {
                    serde_json::from_str(&fm_json).unwrap_or_default()
                };
            let aliases: Vec<String> = if aliases_json == "[]" {
                Vec::new()
            } else {
                serde_json::from_str(&aliases_json).unwrap_or_default()
            };
            let tags = tags_map.get(&rel_path).cloned().unwrap_or_default();
            let backlink_count = *in_counts.get(&rel_path).unwrap_or(&0);
            let outgoing_count = *out_counts.get(&rel_path).unwrap_or(&0);

            out.push(NoteSummary {
                vault_id: vault_id.to_string(),
                rel_path,
                title,
                folder: folder_val,
                frontmatter,
                aliases,
                tags,
                word_count: word_count.max(0) as usize,
                mtime_ms,
                size_bytes,
                is_bookmarked,
                backlink_count,
                outgoing_count,
            });
        }
        Ok(out)
    }

    /// Lists indexed notes using deterministic SQLite-pushed keyset pagination.
    pub fn list_notes_page(
        &self,
        vault_id: &str,
        folder: Option<&str>,
        cursor: Option<&str>,
        limit: Option<usize>,
    ) -> Result<ListPage<NoteSummary>> {
        let after = cursor.map(parse_note_cursor).transpose()?;
        let folder_norm = normalize_folder_filter(folder);

        // Unbounded requests without a cursor reuse the bulk loader (single degree/tags pass).
        if limit.is_none() && after.is_none() {
            let items = self.list_notes(vault_id, folder)?;
            let total = items.len();
            return Ok(ListPage {
                items,
                total,
                has_more: false,
                next_cursor: None,
            });
        }

        let conn = self.read_conn()?;
        let total = count_notes_in_folder(&conn, vault_id, folder_norm.as_deref())?;
        let fetch_limit: i64 = match limit {
            Some(lim) => lim.saturating_add(1).min(i64::MAX as usize) as i64,
            None => -1,
        };
        let raw_rows = query_notes_page_rows(
            &conn,
            vault_id,
            folder_norm.as_deref(),
            after.as_ref(),
            fetch_limit,
        )?;
        let (page_rows, has_more) = match limit {
            Some(lim) if raw_rows.len() > lim => {
                let mut rows = raw_rows;
                rows.truncate(lim);
                (rows, true)
            }
            _ => (raw_rows, false),
        };
        let items = hydrate_paged_summaries(&conn, vault_id, page_rows)?;
        let next_cursor = if has_more {
            items.last().map(|n| n.rel_path.clone())
        } else {
            None
        };
        Ok(ListPage {
            items,
            total,
            has_more,
            next_cursor,
        })
    }
}

fn count_notes_in_folder(
    conn: &Connection,
    vault_id: &str,
    folder_norm: Option<&str>,
) -> Result<usize> {
    let count = if let Some(flt) = folder_norm {
        let prefix_like = format!("{}/%", escape_like_pattern(flt));
        conn.prepare_cached(
            "SELECT COUNT(*) FROM notes
             WHERE vault_id = ?1
               AND (LOWER(folder) = ?2 OR LOWER(folder) LIKE ?3 ESCAPE '\\')",
        )?
        .query_row(params![vault_id, flt, prefix_like], |r| r.get::<_, i64>(0))?
    } else {
        conn.prepare_cached("SELECT COUNT(*) FROM notes WHERE vault_id = ?1")?
            .query_row(params![vault_id], |r| r.get::<_, i64>(0))?
    };
    Ok(count.max(0) as usize)
}

fn query_notes_page_rows(
    conn: &Connection,
    vault_id: &str,
    folder_norm: Option<&str>,
    after: Option<&(String, String, String)>,
    fetch_limit: i64,
) -> Result<Vec<RawNoteRow>> {
    match (folder_norm, after) {
        (Some(flt), Some((cf, ct, cp))) => {
            let prefix_like = format!("{}/%", escape_like_pattern(flt));
            let mut stmt = conn.prepare_cached(
                "SELECT rel_path, title, folder, frontmatter_json, aliases_json, word_count,
                            mtime_ms, size_bytes, is_bookmarked
                     FROM notes
                     WHERE vault_id = ?1
                       AND (LOWER(folder) = ?2 OR LOWER(folder) LIKE ?3 ESCAPE '\\')
                       AND (LOWER(folder), LOWER(title), rel_path) > (?4, ?5, ?6)
                     ORDER BY LOWER(folder) ASC, LOWER(title) ASC, rel_path ASC
                     LIMIT ?7",
            )?;
            let rows = stmt.query_map(
                params![vault_id, flt, prefix_like, cf, ct, cp, fetch_limit],
                map_note_row,
            )?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        }
        (Some(flt), None) => {
            let prefix_like = format!("{}/%", escape_like_pattern(flt));
            let mut stmt = conn.prepare_cached(
                "SELECT rel_path, title, folder, frontmatter_json, aliases_json, word_count,
                            mtime_ms, size_bytes, is_bookmarked
                     FROM notes
                     WHERE vault_id = ?1
                       AND (LOWER(folder) = ?2 OR LOWER(folder) LIKE ?3 ESCAPE '\\')
                     ORDER BY LOWER(folder) ASC, LOWER(title) ASC, rel_path ASC
                     LIMIT ?4",
            )?;
            let rows = stmt.query_map(
                params![vault_id, flt, prefix_like, fetch_limit],
                map_note_row,
            )?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        }
        (None, Some((cf, ct, cp))) => {
            let mut stmt = conn.prepare_cached(
                "SELECT rel_path, title, folder, frontmatter_json, aliases_json, word_count,
                            mtime_ms, size_bytes, is_bookmarked
                     FROM notes
                     WHERE vault_id = ?1
                       AND (LOWER(folder), LOWER(title), rel_path) > (?2, ?3, ?4)
                     ORDER BY LOWER(folder) ASC, LOWER(title) ASC, rel_path ASC
                     LIMIT ?5",
            )?;
            let rows = stmt.query_map(params![vault_id, cf, ct, cp, fetch_limit], map_note_row)?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        }
        (None, None) => {
            let mut stmt = conn.prepare_cached(
                "SELECT rel_path, title, folder, frontmatter_json, aliases_json, word_count,
                            mtime_ms, size_bytes, is_bookmarked
                     FROM notes
                     WHERE vault_id = ?1
                     ORDER BY LOWER(folder) ASC, LOWER(title) ASC, rel_path ASC
                     LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![vault_id, fetch_limit], map_note_row)?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        }
    }
}

pub(in crate::storage::db) fn hydrate_paged_summaries(
    conn: &Connection,
    vault_id: &str,
    mut page_rows: Vec<RawNoteRow>,
) -> Result<Vec<NoteSummary>> {
    let mut tag_stmt = conn.prepare_cached(
        "SELECT tag FROM tags WHERE vault_id = ?1 AND note_path = ?2 ORDER BY tag ASC",
    )?;
    let mut in_stmt = conn.prepare_cached(
        "SELECT COUNT(DISTINCT source_path) FROM links
         WHERE vault_id = ?1 AND target_resolved_path = ?2 AND source_path != ?2",
    )?;
    let mut out_stmt =
        conn.prepare_cached("SELECT COUNT(*) FROM links WHERE vault_id = ?1 AND source_path = ?2")?;

    let mut items = Vec::with_capacity(page_rows.len());
    for (
        rel_path,
        title,
        folder_val,
        fm_json,
        aliases_json,
        word_count,
        mtime_ms,
        size_bytes,
        is_bookmarked,
    ) in page_rows.drain(..)
    {
        let frontmatter: BTreeMap<String, serde_json::Value> = if fm_json == "{}" {
            BTreeMap::new()
        } else {
            serde_json::from_str(&fm_json).unwrap_or_default()
        };
        let aliases: Vec<String> = if aliases_json == "[]" {
            Vec::new()
        } else {
            serde_json::from_str(&aliases_json).unwrap_or_default()
        };
        let tags: Vec<String> = tag_stmt
            .query_map(params![vault_id, &rel_path], |r| r.get(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let backlink_count = in_stmt
            .query_row(params![vault_id, &rel_path], |r| r.get::<_, i64>(0))?
            .max(0) as usize;
        let outgoing_count = out_stmt
            .query_row(params![vault_id, &rel_path], |r| r.get::<_, i64>(0))?
            .max(0) as usize;

        items.push(NoteSummary {
            vault_id: vault_id.to_string(),
            rel_path,
            title,
            folder: folder_val,
            frontmatter,
            aliases,
            tags,
            word_count: word_count.max(0) as usize,
            mtime_ms,
            size_bytes,
            is_bookmarked,
            backlink_count,
            outgoing_count,
        });
    }
    Ok(items)
}
