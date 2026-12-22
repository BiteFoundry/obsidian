//! Note listing, resolution, detail loading, text edits, moves, bookmarks, and paging helpers.

mod detail;
mod list;
mod queries;

pub(super) use list::hydrate_paged_summaries;
pub(super) use queries::{load_tags_for_note, load_tags_map, map_note_row, parse_task_cursor};

use anyhow::{anyhow, Result};
use rusqlite::params;

use super::{tx::notes_matching_keys, Storage};
use crate::{
    config::{AppConfig, VaultProfile},
    models::{NoteMove, NoteTextReplacement, VaultSummary},
    vault::{
        fs::{
            move_note, note_identifier_keys, replace_note_text, resolve_note_identifier,
            rewrite_wikilinks_for_move_paths, safe_vault_path,
        },
        merged_vaults,
    },
};

impl Storage {
    pub fn note_count(&self, vault_id: &str) -> Result<usize> {
        let conn = self.read_conn()?;
        let count: i64 = conn
            .prepare_cached("SELECT COUNT(*) FROM notes WHERE vault_id = ?1")?
            .query_row(params![vault_id], |r| r.get(0))?;
        Ok(count.max(0) as usize)
    }

    /// Lists every registered or discovered vault with its indexed note count, without scanning
    /// any vault: one that was never indexed counts 0.
    pub fn vault_summaries(
        &self,
        cfg: &AppConfig,
        active_id: Option<&str>,
    ) -> Result<Vec<VaultSummary>> {
        merged_vaults(cfg)
            .into_iter()
            .map(|v| {
                Ok(VaultSummary {
                    exists: v.path.is_dir(),
                    active: active_id == Some(v.id.as_str()),
                    note_count: self.note_count(&v.id)?,
                    id: v.id,
                    name: v.name,
                    path: v.path,
                    discovered: v.discovered,
                    open_in_obsidian: v.open_in_obsidian,
                })
            })
            .collect()
    }

    /// Resolves any user-provided note identifier (relative path, title, stem, or alias) in
    /// `vault_id`, reading only the notes that share its name or alias.
    pub fn resolve_note_path(&self, vault_id: &str, note_ref: &str) -> Result<String> {
        let keys = note_identifier_keys(note_ref);
        let (paths, aliases) = notes_matching_keys(&*self.read_conn()?, vault_id, &keys)?;
        resolve_note_identifier(note_ref, &paths, &aliases)
    }

    pub fn replace_note_text(
        &self,
        vault: &VaultProfile,
        note: &str,
        find: &str,
        replace: &str,
    ) -> Result<NoteTextReplacement> {
        let rel_path = self.resolve_note_path(&vault.id, note)?;
        let abs_path = safe_vault_path(&vault.path, &rel_path)?;
        let matches = replace_note_text(&abs_path, find, replace)?;
        let replaced = matches == 1;
        let mut warnings = Vec::new();
        if replaced {
            warnings.extend(self.index_saved(vault, std::slice::from_ref(&rel_path)));
        }
        Ok(NoteTextReplacement {
            warnings,
            replaced,
            matches,
            rel_path,
        })
    }

    /// Move a note in an indexed vault and refresh its backlinks and bookmark.
    pub fn move_note_with_links(
        &self,
        vault: &VaultProfile,
        src: &str,
        dst: &str,
    ) -> Result<NoteMove> {
        let (paths, aliases) = self.all_paths_and_aliases(&vault.id)?;
        let from = resolve_note_identifier(src, &paths, &aliases)?;
        let was_bookmarked = self
            .get_note_summary(&vault.id, &from)?
            .is_some_and(|summary| summary.is_bookmarked);
        let to = move_note(&vault.path, &from, dst)?;
        let rewritten_paths =
            rewrite_wikilinks_for_move_paths(&vault.path, &from, &to, &paths, &aliases)?;
        let updated_links_in_notes = rewritten_paths.len();
        let mut changed_paths = Vec::with_capacity(rewritten_paths.len() + 2);
        changed_paths.push(from.clone());
        changed_paths.push(to.clone());
        changed_paths.extend(rewritten_paths);
        let mut warnings: Vec<_> = self
            .index_saved(vault, &changed_paths)
            .into_iter()
            .collect();
        let mut bookmark_preserved = false;
        if was_bookmarked {
            match self.set_bookmark(&vault.id, &to, true) {
                Ok(()) => bookmark_preserved = true,
                Err(e) => warnings.push(format!("Moved, but could not restore bookmark: {e}")),
            }
        }
        Ok(NoteMove {
            moved: true,
            from,
            to,
            updated_links_in_notes,
            bookmark_preserved,
            warnings,
        })
    }

    /// Toggles bookmark flag on a note, returning the new bookmarked state.
    pub fn toggle_bookmark(&self, vault_id: &str, rel_path: &str) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("Storage lock poisoned"))?;
        let current: i64 = conn
            .prepare_cached(
                "SELECT is_bookmarked FROM notes WHERE vault_id = ?1 AND rel_path = ?2",
            )?
            .query_row(params![vault_id, rel_path], |r| r.get(0))?;
        let next = current == 0;
        update_bookmark(&conn, vault_id, rel_path, next)?;
        Ok(next)
    }

    pub fn set_bookmark(&self, vault_id: &str, rel_path: &str, bookmarked: bool) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("Storage lock poisoned"))?;
        update_bookmark(&conn, vault_id, rel_path, bookmarked)
    }
}

fn update_bookmark(
    conn: &rusqlite::Connection,
    vault_id: &str,
    rel_path: &str,
    value: bool,
) -> Result<()> {
    let mut stmt = conn.prepare_cached(
        "UPDATE notes SET is_bookmarked = ?1 WHERE vault_id = ?2 AND rel_path = ?3",
    )?;
    if stmt.execute(params![value, vault_id, rel_path])? == 0 {
        return Err(anyhow!("No matching note to bookmark"));
    }
    Ok(())
}
