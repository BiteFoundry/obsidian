use std::collections::HashMap;

use anyhow::Result;
use rusqlite::{params, Connection};

use crate::{
    models::{CodedError, ListPage},
    vault::fs::{folder_from_rel_path, title_from_rel_path},
};

pub(super) type RawNoteRow = (String, String, String, String, String, i64, i64, i64, bool);

pub(super) fn normalize_folder_filter(folder: Option<&str>) -> Option<String> {
    folder
        .map(|f| {
            f.trim()
                .replace('\\', "/")
                .trim_matches('/')
                .to_ascii_lowercase()
        })
        .filter(|f| !f.is_empty())
}

pub(super) fn map_note_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RawNoteRow> {
    Ok((
        r.get::<_, String>(0)?,
        r.get::<_, String>(1)?,
        r.get::<_, String>(2)?,
        r.get::<_, String>(3)?,
        r.get::<_, String>(4)?,
        r.get::<_, i64>(5)?,
        r.get::<_, i64>(6)?,
        r.get::<_, i64>(7)?,
        r.get::<_, i64>(8)? != 0,
    ))
}

pub(in crate::storage::db) fn page_after<T, K: Ord>(
    mut sorted: Vec<(K, T)>,
    after: Option<K>,
    limit: Option<usize>,
    cursor_of: impl Fn(&T) -> String,
) -> ListPage<T> {
    sorted.sort_by(|(ka, _), (kb, _)| ka.cmp(kb));
    let total = sorted.len();
    let filtered = sorted.into_iter().filter_map(|(k, item)| match &after {
        Some(bound) if k <= *bound => None,
        _ => Some(item),
    });
    let (items, has_more) = match limit {
        Some(lim) => {
            let mut taken: Vec<T> = filtered.take(lim.saturating_add(1)).collect();
            let has_more = taken.len() > lim;
            if has_more {
                taken.truncate(lim);
            }
            (taken, has_more)
        }
        None => (filtered.collect(), false),
    };
    let next_cursor = if has_more {
        items.last().map(cursor_of)
    } else {
        None
    };
    ListPage {
        items,
        total,
        has_more,
        next_cursor,
    }
}

pub(in crate::storage::db) fn parse_note_cursor(raw: &str) -> Result<(String, String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CodedError::new("invalid_argument", format!("Invalid cursor: '{raw}'")).into());
    }
    let folder = folder_from_rel_path(trimmed).to_ascii_lowercase();
    let title = title_from_rel_path(trimmed).to_ascii_lowercase();
    Ok((folder, title, trimmed.to_string()))
}

pub(in crate::storage::db) fn parse_task_cursor(
    raw: &str,
) -> Result<(bool, String, String, usize)> {
    let mut parts = raw.splitn(3, ':');
    let checked_str = parts.next().unwrap_or("");
    let line_str = parts.next().unwrap_or("");
    let note_path = parts.next().unwrap_or("");
    let checked = match checked_str {
        "0" => false,
        "1" => true,
        _ => {
            return Err(
                CodedError::new("invalid_argument", format!("Invalid cursor: '{raw}'")).into(),
            );
        }
    };
    let line_no: usize = line_str.parse().map_err(|_| {
        anyhow::Error::from(CodedError::new(
            "invalid_argument",
            format!("Invalid cursor: '{raw}'"),
        ))
    })?;
    if note_path.trim().is_empty() {
        return Err(CodedError::new("invalid_argument", format!("Invalid cursor: '{raw}'")).into());
    }
    let note_title = title_from_rel_path(note_path).to_ascii_lowercase();
    Ok((checked, note_title, note_path.to_string(), line_no))
}

pub(in crate::storage::db) fn load_tags_map(
    conn: &Connection,
    vault_id: &str,
) -> Result<HashMap<String, Vec<String>>> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    let mut stmt = conn
        .prepare_cached("SELECT note_path, tag FROM tags WHERE vault_id = ?1 ORDER BY tag ASC")?;
    let rows = stmt.query_map(params![vault_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    for r in rows {
        let (path, tag) = r?;
        map.entry(path).or_default().push(tag);
    }
    Ok(map)
}

pub(in crate::storage::db) fn load_tags_for_note(
    conn: &Connection,
    vault_id: &str,
    note_path: &str,
) -> Result<Vec<String>> {
    let mut stmt = conn.prepare_cached(
        "SELECT tag FROM tags WHERE vault_id = ?1 AND note_path = ?2 ORDER BY tag ASC",
    )?;
    let rows = stmt.query_map(params![vault_id, note_path], |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for t in rows {
        out.push(t?);
    }
    Ok(out)
}

pub(in crate::storage::db) fn load_degree_maps(
    conn: &Connection,
    vault_id: &str,
) -> Result<(HashMap<String, usize>, HashMap<String, usize>)> {
    let mut in_deg: HashMap<String, usize> = HashMap::new();
    let mut out_deg: HashMap<String, usize> = HashMap::new();

    {
        let mut stmt = conn.prepare_cached(
            "SELECT target_resolved_path, COUNT(DISTINCT source_path)
             FROM links
             WHERE vault_id = ?1 AND target_resolved_path IS NOT NULL AND source_path != target_resolved_path
             GROUP BY target_resolved_path",
        )?;
        let rows = stmt.query_map(params![vault_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as usize))
        })?;
        for r in rows {
            let (p, c) = r?;
            in_deg.insert(p, c);
        }
    }
    {
        let mut stmt = conn.prepare_cached(
            "SELECT source_path, COUNT(*)
             FROM links
             WHERE vault_id = ?1
             GROUP BY source_path",
        )?;
        let rows = stmt.query_map(params![vault_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as usize))
        })?;
        for r in rows {
            let (p, c) = r?;
            out_deg.insert(p, c);
        }
    }
    Ok((in_deg, out_deg))
}
