use std::{
    collections::{HashMap, HashSet},
    fs,
    time::Instant,
};

use anyhow::{anyhow, Result};
use rusqlite::{params, TransactionBehavior};

use super::super::{
    tx::{
        compute_removed_paths, decode_utf8_lossy, delete_note_in_tx, index_stats_on_conn,
        insert_alias_names, resolve_affected_links_in_tx, resolve_all_links_in_tx,
        upsert_note_in_tx,
    },
    Storage,
};
use crate::{
    config::VaultProfile,
    models::{IndexStats, ParsedNote},
    vault::{
        fs::{
            content_sha256_hex, scan_vault_markdown_files_report, title_from_rel_path,
            DiskNoteEntry,
        },
        parser::parse_markdown,
    },
};

type ExistingRow = (i64, i64, i64, String, bool, String);

struct PreparedNote<'a> {
    entry: &'a DiskNoteEntry,
    parsed: ParsedNote,
    disk_hash: String,
    is_bookmarked: bool,
    prev_aliases: Option<&'a str>,
}

struct WorkItem<'a> {
    entry: &'a DiskNoteEntry,
    stored_hash_to_skip: Option<&'a str>,
    is_bookmarked: bool,
    prev_aliases: Option<&'a str>,
}

impl Storage {
    pub fn sync_vault_with_options(
        &self,
        vault: &VaultProfile,
        force_hash_check: bool,
    ) -> Result<IndexStats> {
        let start = Instant::now();
        let vault_id = vault.id.as_str();

        // Snapshot existing metadata briefly, then release the SQLite lock before doing
        // filesystem reads, SHA-256 hashing, and Markdown parsing so concurrent readers stay fast.
        // The snapshot precedes the scan: a note another writer creates and indexes in between
        // must look new here, not deleted.
        let existing = self.snapshot_existing_notes(vault_id)?;
        let scan = scan_vault_markdown_files_report(&vault.path)?;
        let disk_entries = scan.entries;
        let disk_set: HashSet<String> = disk_entries.iter().map(|e| e.rel_path.clone()).collect();
        // A directory the scan could not read must not look like a deleted one: rows under it
        // stay as they are (bookmark included) until a later scan can read it again.
        let removed_paths =
            compute_removed_paths(existing.keys(), &disk_set, &scan.unreadable_dirs);

        let work = build_sync_work_items(&disk_entries, &existing, force_hash_check);
        let to_upsert = prepare_notes_parallel(&work);

        self.apply_vault_sync_tx(
            vault,
            &disk_entries,
            existing.len(),
            &removed_paths,
            &to_upsert,
            force_hash_check,
            scan.unreadable_dirs.len(),
            start,
        )
    }

    fn snapshot_existing_notes(&self, vault_id: &str) -> Result<HashMap<String, ExistingRow>> {
        let mut existing: HashMap<String, ExistingRow> = HashMap::new();
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("Storage lock poisoned"))?;
        let mut stmt = conn.prepare_cached(
            "SELECT rel_path, mtime_ms, mtime_ns, size_bytes, content_hash, is_bookmarked, aliases_json
             FROM notes WHERE vault_id = ?1",
        )?;
        let rows = stmt.query_map(params![vault_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, i64>(5)? != 0,
                row.get::<_, String>(6)?,
            ))
        })?;
        for r in rows {
            let (rp, mt_ms, mt_ns, sz, hash, bm, aliases) = r?;
            existing.insert(rp, (mt_ms, mt_ns, sz, hash, bm, aliases));
        }
        Ok(existing)
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_vault_sync_tx(
        &self,
        vault: &VaultProfile,
        disk_entries: &[DiskNoteEntry],
        existing_len: usize,
        removed_paths: &[String],
        to_upsert: &[PreparedNote<'_>],
        force_hash_check: bool,
        unreadable_dirs_len: usize,
        start: Instant,
    ) -> Result<IndexStats> {
        let vault_id = vault.id.as_str();
        let updated_count = to_upsert.len();
        let removed_count = removed_paths.len();
        let needs_link_resolution = updated_count > 0 || removed_count > 0;

        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("Storage lock poisoned"))?;

        // Fast no-op path: nothing changed and not a first index or forced repair.
        if !needs_link_resolution && !force_hash_check && existing_len > 0 {
            let mut stats = index_stats_on_conn(
                &conn,
                vault,
                disk_entries.len(),
                0,
                0,
                start.elapsed().as_millis() as u64,
            )?;
            stats.unreadable_dirs = unreadable_dirs_len;
            return Ok(stats);
        }

        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Recheck under the write lock before clearing FTS rows. Another process may have
        // indexed this vault while we were reading files.
        let first_index = existing_len == 0
            && !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM notes WHERE vault_id = ?1)",
                params![vault_id],
                |r| r.get::<_, bool>(0),
            )?;
        if first_index {
            tx.execute(
                "DELETE FROM notes_fts WHERE vault_id = ?1",
                params![vault_id],
            )?;
        }

        // Inputs for incremental link resolution (same sets `sync_paths` builds).
        let mut affected_sources: HashSet<String> = HashSet::new();
        let mut affected_targets: HashSet<String> = HashSet::new();
        let mut name_candidates: HashSet<String> = HashSet::new();
        let mut resolve_unresolved = false;

        for rel in removed_paths {
            delete_note_in_tx(&tx, vault_id, rel)?;
            affected_targets.insert(rel.clone());
            name_candidates.insert(title_from_rel_path(rel).to_ascii_lowercase());
            resolve_unresolved = true;
        }

        for item in to_upsert {
            let entry = item.entry;
            upsert_note_in_tx(
                &tx,
                vault_id,
                &entry.rel_path,
                &entry.title,
                &entry.folder,
                &item.parsed,
                entry.mtime_ms,
                entry.mtime_ns,
                entry.size_bytes,
                &item.disk_hash,
                item.is_bookmarked,
                !first_index,
            )?;

            affected_sources.insert(entry.rel_path.clone());
            match item.prev_aliases {
                None => {
                    resolve_unresolved = true;
                    name_candidates.insert(entry.title.to_ascii_lowercase());
                    insert_alias_names(&mut name_candidates, &item.parsed.aliases);
                }
                Some(prev_json) => {
                    let new_json =
                        serde_json::to_string(&item.parsed.aliases).unwrap_or_else(|_| "[]".into());
                    if prev_json != new_json {
                        resolve_unresolved = true;
                        affected_targets.insert(entry.rel_path.clone());
                        let prev: Vec<String> = serde_json::from_str(prev_json).unwrap_or_default();
                        insert_alias_names(&mut name_candidates, &prev);
                        insert_alias_names(&mut name_candidates, &item.parsed.aliases);
                    }
                }
            }
        }

        if force_hash_check {
            // Explicit reindex is the full repair path: every link is re-resolved even when no
            // file changed.
            resolve_all_links_in_tx(&tx, vault_id)?;
        } else if needs_link_resolution {
            // The first index re-resolves every link, and so does a sync that touches more than
            // a quarter of the vault, where the targeted route has no advantage. Otherwise only
            // the links that can have changed are redone.
            let vault_size = disk_entries.len().max(existing_len);
            let bulk_change = (updated_count + removed_count) * 4 > vault_size;
            if first_index || bulk_change {
                resolve_all_links_in_tx(&tx, vault_id)?;
            } else {
                resolve_affected_links_in_tx(
                    &tx,
                    vault_id,
                    &affected_sources,
                    &affected_targets,
                    resolve_unresolved,
                    &name_candidates,
                )?;
            }
        }

        let mut stats = index_stats_on_conn(
            &tx,
            vault,
            disk_entries.len(),
            updated_count,
            removed_count,
            start.elapsed().as_millis() as u64,
        )?;
        stats.unreadable_dirs = unreadable_dirs_len;
        tx.commit()?;

        Ok(stats)
    }
}

fn build_sync_work_items<'a>(
    disk_entries: &'a [DiskNoteEntry],
    existing: &'a HashMap<String, ExistingRow>,
    force_hash_check: bool,
) -> Vec<WorkItem<'a>> {
    let mut work: Vec<WorkItem<'_>> = Vec::new();
    for entry in disk_entries {
        match existing.get(&entry.rel_path) {
            Some((mt_ms, mt_ns, sz, stored_hash, is_bm, aliases))
                if *mt_ms == entry.mtime_ms
                    && *mt_ns == entry.mtime_ns
                    && *sz == entry.size_bytes =>
            {
                if force_hash_check {
                    work.push(WorkItem {
                        entry,
                        stored_hash_to_skip: (!stored_hash.is_empty())
                            .then_some(stored_hash.as_str()),
                        is_bookmarked: *is_bm,
                        prev_aliases: Some(aliases.as_str()),
                    });
                }
            }
            existing_row => {
                work.push(WorkItem {
                    entry,
                    stored_hash_to_skip: None,
                    is_bookmarked: existing_row.map(|t| t.4).unwrap_or(false),
                    prev_aliases: existing_row.map(|t| t.5.as_str()),
                });
            }
        }
    }
    work
}

fn prepare_item<'a>(item: &WorkItem<'a>) -> Option<PreparedNote<'a>> {
    let bytes = fs::read(&item.entry.abs_path).ok()?;
    let disk_hash = content_sha256_hex(&bytes);
    if item
        .stored_hash_to_skip
        .is_some_and(|stored| stored == disk_hash)
    {
        return None;
    }
    let raw = decode_utf8_lossy(bytes);
    let parsed = parse_markdown(&item.entry.rel_path, &item.entry.title, &raw);
    Some(PreparedNote {
        entry: item.entry,
        parsed,
        disk_hash,
        is_bookmarked: item.is_bookmarked,
        prev_aliases: item.prev_aliases,
    })
}

fn prepare_notes_parallel<'a>(work: &[WorkItem<'a>]) -> Vec<PreparedNote<'a>> {
    if work.len() < 8 {
        return work.iter().filter_map(prepare_item).collect();
    }
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(8)
        .min(work.len());
    if workers <= 1 {
        return work.iter().filter_map(prepare_item).collect();
    }
    let chunk_size = work.len().div_ceil(workers);
    std::thread::scope(|s| {
        let handles: Vec<_> = work
            .chunks(chunk_size)
            .map(|chunk| {
                s.spawn(move || {
                    let mut local = Vec::with_capacity(chunk.len());
                    for item in chunk {
                        if let Some(prepared) = prepare_item(item) {
                            local.push(prepared);
                        }
                    }
                    local
                })
            })
            .collect();
        let mut out = Vec::with_capacity(work.len());
        for handle in handles {
            if let Ok(local) = handle.join() {
                out.extend(local);
            }
        }
        out
    })
}
