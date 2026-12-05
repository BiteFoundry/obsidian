use std::{collections::HashMap, fs};

use anyhow::{anyhow, Context, Result};
use rusqlite::{params, OptionalExtension};

use super::super::{
    tx::{decode_utf8_lossy, notes_matching_keys},
    Storage, VaultPathsAndAliases,
};
use super::queries::map_note_row;
use crate::{
    config::VaultProfile,
    models::{NoteContent, NoteDetail, NoteOmittedCounts, NoteSummary},
    vault::{
        fs::{
            file_mtime_and_size, hydrate_parsed_note_links_indexed, safe_vault_path,
            title_from_rel_path, wikilink_target_key, VaultLinkIndex,
        },
        parser::parse_markdown,
    },
};

impl Storage {
    pub fn all_paths_and_aliases(&self, vault_id: &str) -> Result<VaultPathsAndAliases> {
        let conn = self.read_conn()?;
        let mut stmt =
            conn.prepare_cached("SELECT rel_path, aliases_json FROM notes WHERE vault_id = ?1")?;
        let rows = stmt.query_map(params![vault_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut paths = Vec::new();
        let mut aliases_map = HashMap::new();
        for r in rows {
            let (rp, aj) = r?;
            if aj != "[]" {
                let aliases: Vec<String> = serde_json::from_str(&aj).unwrap_or_default();
                if !aliases.is_empty() {
                    aliases_map.insert(rp.clone(), aliases);
                }
            }
            paths.push(rp);
        }
        Ok((paths, aliases_map))
    }

    /// Resolves the note and reads its Markdown without constructing the detail view.
    pub fn load_note_content(&self, vault: &VaultProfile, note_ref: &str) -> Result<NoteContent> {
        let rel_path = self.resolve_note_path(&vault.id, note_ref)?;
        let abs_path = safe_vault_path(&vault.path, &rel_path)?;
        let (mtime_ms, _) = file_mtime_and_size(&abs_path);
        let raw_bytes = fs::read(&abs_path)
            .with_context(|| format!("Failed to read note: {}", abs_path.display()))?;
        Ok(NoteContent {
            title: title_from_rel_path(&rel_path),
            rel_path,
            raw_markdown: decode_utf8_lossy(raw_bytes),
            mtime_ms,
        })
    }

    /// Counts for the omitted object of a compact read. One query, no file access.
    pub fn note_omitted_counts(&self, vault_id: &str, rel_path: &str) -> Result<NoteOmittedCounts> {
        let conn = self.read_conn()?;
        let (backlinks, outgoing_links, tags, headings, tasks, aliases_json): (
            i64,
            i64,
            i64,
            i64,
            i64,
            Option<String>,
        ) = conn
            .prepare_cached(
                "SELECT
                  (SELECT COUNT(DISTINCT source_path) FROM links
                    WHERE vault_id = ?1 AND target_resolved_path = ?2 AND source_path != ?2),
                  (SELECT COUNT(*) FROM links    WHERE vault_id = ?1 AND source_path = ?2),
                  (SELECT COUNT(*) FROM tags     WHERE vault_id = ?1 AND note_path = ?2),
                  (SELECT COUNT(*) FROM headings WHERE vault_id = ?1 AND note_path = ?2),
                  (SELECT COUNT(*) FROM tasks    WHERE vault_id = ?1 AND note_path = ?2),
                  (SELECT aliases_json FROM notes WHERE vault_id = ?1 AND rel_path = ?2)",
            )?
            .query_row(params![vault_id, rel_path], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })?;
        let aliases = aliases_json
            .as_deref()
            .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
            .map_or(0, |v| v.len());
        Ok(NoteOmittedCounts {
            backlinks: backlinks.max(0) as usize,
            outgoing_links: outgoing_links.max(0) as usize,
            tags: tags.max(0) as usize,
            aliases,
            headings: headings.max(0) as usize,
            tasks: tasks.max(0) as usize,
        })
    }

    /// Loads complete `NoteDetail` from disk + SQLite index (with resolved wikilinks, images, backlinks, outgoing links).
    pub fn load_note_detail(&self, vault: &VaultProfile, note_ref: &str) -> Result<NoteDetail> {
        let rel_path = self.resolve_note_path(&vault.id, note_ref)?;
        let abs_path = safe_vault_path(&vault.path, &rel_path)?;
        let raw_bytes = fs::read(&abs_path)
            .with_context(|| format!("Failed to read note: {}", abs_path.display()))?;
        let raw_markdown = decode_utf8_lossy(raw_bytes);
        let title = title_from_rel_path(&rel_path);
        let mut parsed = parse_markdown(&rel_path, &title, &raw_markdown);

        let keys = parsed
            .wikilinks
            .iter()
            .filter_map(|wl| wikilink_target_key(&wl.target_raw))
            .collect();
        let (paths, aliases) = notes_matching_keys(&*self.read_conn()?, &vault.id, &keys)?;
        let link_index = VaultLinkIndex::build(&paths, &aliases);
        let images =
            hydrate_parsed_note_links_indexed(&vault.path, &rel_path, &mut parsed, &link_index);

        let summary = self
            .get_note_summary(&vault.id, &rel_path)?
            .ok_or_else(|| anyhow!("Note missing from index: {rel_path}"))?;
        let backlinks = self.get_backlinks(&vault.id, &rel_path)?;
        let outgoing_links = self.get_outgoing_links(vault, &rel_path)?;

        Ok(NoteDetail {
            summary,
            raw_markdown,
            parsed,
            backlinks,
            outgoing_links,
            images,
        })
    }

    pub fn get_note_summary(&self, vault_id: &str, rel_path: &str) -> Result<Option<NoteSummary>> {
        let conn = self.read_conn()?;
        let row = conn
            .prepare_cached(
                "SELECT rel_path, title, folder, frontmatter_json, aliases_json, word_count,
                        mtime_ms, size_bytes, is_bookmarked
                 FROM notes
                 WHERE vault_id = ?1 AND rel_path = ?2",
            )?
            .query_row(params![vault_id, rel_path], map_note_row)
            .optional()?;

        let Some((
            rp,
            title,
            folder,
            fm_json,
            aliases_json,
            word_count,
            mtime_ms,
            size_bytes,
            is_bookmarked,
        )) = row
        else {
            return Ok(None);
        };

        let mut tags = Vec::new();
        {
            let mut stmt = conn.prepare_cached(
                "SELECT tag FROM tags WHERE vault_id = ?1 AND note_path = ?2 ORDER BY tag ASC",
            )?;
            let rows = stmt.query_map(params![vault_id, rp], |r| r.get::<_, String>(0))?;
            for t in rows {
                tags.push(t?);
            }
        }
        let backlink_count: i64 = conn
            .prepare_cached(
                "SELECT COUNT(DISTINCT source_path) FROM links
                 WHERE vault_id = ?1 AND target_resolved_path = ?2 AND source_path != ?2",
            )?
            .query_row(params![vault_id, rp], |r| r.get(0))?;
        let outgoing_count: i64 = conn
            .prepare_cached("SELECT COUNT(*) FROM links WHERE vault_id = ?1 AND source_path = ?2")?
            .query_row(params![vault_id, rp], |r| r.get(0))?;

        Ok(Some(NoteSummary {
            vault_id: vault_id.to_string(),
            rel_path: rp,
            title,
            folder,
            frontmatter: serde_json::from_str(&fm_json).unwrap_or_default(),
            aliases: serde_json::from_str(&aliases_json).unwrap_or_default(),
            tags,
            word_count: word_count.max(0) as usize,
            mtime_ms,
            size_bytes,
            is_bookmarked,
            backlink_count: backlink_count.max(0) as usize,
            outgoing_count: outgoing_count.max(0) as usize,
        }))
    }
}
