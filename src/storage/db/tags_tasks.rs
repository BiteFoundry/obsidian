//! Tag counts, tag filtering, checklist task listing, and headings queries.

use anyhow::Result;
use rusqlite::{params, Connection};

use super::{
    notes::{hydrate_paged_summaries, map_note_row, parse_task_cursor},
    Storage,
};
use crate::models::{HeadingEntry, ListPage, NoteSummary, TagCount, TaskEntry, TaskFilter};

impl Storage {
    pub fn list_tags(&self, vault_id: &str) -> Result<Vec<TagCount>> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(
            "SELECT tag, COUNT(DISTINCT note_path) AS cnt
             FROM tags
             WHERE vault_id = ?1
             GROUP BY tag
             ORDER BY cnt DESC, tag ASC",
        )?;
        let rows = stmt.query_map(params![vault_id], |r| {
            Ok(TagCount {
                tag: r.get(0)?,
                count: r.get::<_, i64>(1)?.max(0) as usize,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Finds notes matching `#tag` (or nested `#tag/...`).
    pub fn find_by_tag(&self, vault_id: &str, tag: &str) -> Result<Vec<NoteSummary>> {
        let clean = tag.trim().trim_start_matches('#').to_ascii_lowercase();
        let conn = self.read_conn()?;
        let rows = conn
            .prepare_cached(
                "SELECT rel_path, title, folder, frontmatter_json, aliases_json, word_count,
                        mtime_ms, size_bytes, is_bookmarked
                 FROM notes n
                 WHERE vault_id = ?1
                   AND EXISTS (
                       SELECT 1 FROM tags t
                       WHERE t.vault_id = n.vault_id AND t.note_path = n.rel_path
                         AND (t.tag = ?2 OR substr(t.tag, 1, length(?2) + 1) = ?2 || '/')
                   )
                 ORDER BY LOWER(folder) ASC, LOWER(title) ASC, rel_path ASC",
            )?
            .query_map(params![vault_id, clean], map_note_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        hydrate_paged_summaries(&conn, vault_id, rows)
    }

    /// Lists tasks across the vault (optionally filtered by status or note).
    pub fn list_tasks(
        &self,
        vault_id: &str,
        filter: TaskFilter,
        note_rel_path: Option<&str>,
    ) -> Result<Vec<TaskEntry>> {
        let conn = self.read_conn()?;
        query_tasks(&conn, vault_id, filter, note_rel_path, None, -1)
    }

    /// Lists tasks using deterministic keyset pagination.
    pub fn list_tasks_page(
        &self,
        vault_id: &str,
        filter: TaskFilter,
        note_rel_path: Option<&str>,
        cursor: Option<&str>,
        limit: Option<usize>,
    ) -> Result<ListPage<TaskEntry>> {
        let after = cursor.map(parse_task_cursor).transpose()?;
        let conn = self.read_conn()?;
        let total: i64 = conn
            .prepare_cached(
                "SELECT COUNT(*)
                 FROM tasks t
                 JOIN notes n ON n.vault_id = t.vault_id AND n.rel_path = t.note_path
                 WHERE t.vault_id = ?1
                   AND (?2 IS NULL OR t.checked = ?2)
                   AND (?3 IS NULL OR t.note_path = ?3 COLLATE NOCASE)",
            )?
            .query_row(
                params![vault_id, checked_filter(filter), note_rel_path],
                |r| r.get(0),
            )?;
        let fetch_limit = limit.map_or(-1, |lim| {
            lim.saturating_add(1).min(i64::MAX as usize) as i64
        });
        let mut items = query_tasks(
            &conn,
            vault_id,
            filter,
            note_rel_path,
            after.as_ref(),
            fetch_limit,
        )?;
        let has_more = limit.is_some_and(|lim| items.len() > lim);
        if let Some(lim) = limit {
            items.truncate(lim);
        }
        let next_cursor = has_more
            .then(|| items.last())
            .flatten()
            .map(|t| format!("{}:{}:{}", usize::from(t.checked), t.line_no, t.note_path));
        Ok(ListPage {
            items,
            total: total.max(0) as usize,
            has_more,
            next_cursor,
        })
    }

    /// Returns headings outline for a specific note.
    pub fn get_headings(&self, vault_id: &str, rel_path: &str) -> Result<Vec<HeadingEntry>> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(
            "SELECT note_path, level, text, line_no
             FROM headings
             WHERE vault_id = ?1 AND note_path = ?2
             ORDER BY line_no ASC",
        )?;
        let rows = stmt.query_map(params![vault_id, rel_path], |r| {
            Ok(HeadingEntry {
                note_path: r.get(0)?,
                level: r.get::<_, i64>(1)?.clamp(1, 6) as u8,
                text: r.get(2)?,
                line_no: r.get::<_, i64>(3)?.max(0) as usize,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }
}

fn checked_filter(filter: TaskFilter) -> Option<bool> {
    match filter {
        TaskFilter::All => None,
        TaskFilter::Open => Some(false),
        TaskFilter::Done => Some(true),
    }
}

/// Tasks in `(checked, LOWER(title), note_path, line_no)` order, strictly after `after`.
fn query_tasks(
    conn: &Connection,
    vault_id: &str,
    filter: TaskFilter,
    note_rel_path: Option<&str>,
    after: Option<&(bool, String, String, usize)>,
    limit: i64,
) -> Result<Vec<TaskEntry>> {
    let (a_checked, a_title, a_path, a_line) = match after {
        Some((c, t, p, l)) => (
            Some(*c),
            Some(t.as_str()),
            Some(p.as_str()),
            Some(*l as i64),
        ),
        None => (None, None, None, None),
    };
    let mut stmt = conn.prepare_cached(
        "SELECT t.note_path, n.title, t.line_no, t.text, t.checked
         FROM tasks t
         JOIN notes n ON n.vault_id = t.vault_id AND n.rel_path = t.note_path
         WHERE t.vault_id = ?1
           AND (?2 IS NULL OR t.checked = ?2)
           AND (?3 IS NULL OR t.note_path = ?3 COLLATE NOCASE)
           AND (?4 IS NULL OR (t.checked, LOWER(n.title), t.note_path, t.line_no) > (?4, ?5, ?6, ?7))
         ORDER BY t.checked ASC, LOWER(n.title) ASC, t.note_path ASC, t.line_no ASC
         LIMIT ?8",
    )?;
    let rows = stmt.query_map(
        params![
            vault_id,
            checked_filter(filter),
            note_rel_path,
            a_checked,
            a_title,
            a_path,
            a_line,
            limit
        ],
        |r| {
            Ok(TaskEntry {
                note_path: r.get(0)?,
                note_title: r.get(1)?,
                line_no: r.get::<_, i64>(2)?.max(0) as usize,
                text: r.get(3)?,
                checked: r.get::<_, i64>(4)? != 0,
            })
        },
    )?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}
