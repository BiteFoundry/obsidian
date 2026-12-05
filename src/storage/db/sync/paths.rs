use std::{collections::HashSet, fs, path::Path, time::Instant};

use anyhow::{anyhow, Result};
use rusqlite::{params, OptionalExtension, TransactionBehavior};

use super::super::{
    tx::{
        decode_utf8_lossy, delete_note_in_tx, index_stats_on_conn, insert_alias_names,
        resolve_affected_links_in_tx, upsert_note_in_tx,
    },
    PathSyncOutcome, Storage,
};
use crate::{
    config::VaultProfile,
    models::IndexStats,
    vault::{
        fs::{
            canonical_rel_path_in_vault, content_sha256_hex, file_mtime_ns_and_size,
            folder_from_rel_path, has_symlink_component_in_vault, note_name_key, safe_vault_path,
            title_from_rel_path,
        },
        parser::parse_markdown,
    },
};

struct LiveNoteDisk {
    rel_path: String,
    raw: String,
    mtime_ms: i64,
    mtime_ns: i64,
    size_bytes: i64,
    content_hash: String,
}

struct DiskInspection {
    live_notes: Vec<LiveNoteDisk>,
    removed_paths: Vec<String>,
    locked_paths: Vec<String>,
}

impl Storage {
    /// Incrementally syncs only the specified Markdown relative paths and removed directory prefixes
    /// (zero full-vault directory scan and zero full-vault link sweep).
    ///
    /// - Reuses `upsert_single_note` for single live Markdown creations/modifications.
    /// - Evaluates actual on-disk path state at batch end so atomic replaces and renames converge cleanly.
    /// - Skips transiently locked/unreadable files (reporting them in `locked_paths`) without poisoning SQLite.
    /// - Deletes removed notes and re-resolves only affected wikilinks/backlinks.
    pub fn sync_paths(
        &self,
        vault: &VaultProfile,
        rel_paths: &[String],
        removed_dir_prefixes: &[String],
    ) -> Result<PathSyncOutcome> {
        self.sync_paths_with_stats(vault, rel_paths, removed_dir_prefixes, true)
    }

    /// Indexes notes the caller just wrote, like `sync_paths` but without the vault totals.
    pub fn index_paths(&self, vault: &VaultProfile, rel_paths: &[String]) -> Result<()> {
        self.sync_paths_with_stats(vault, rel_paths, &[], false)
            .map(|_| ())
    }

    /// Indexes notes a request already saved. The save stands either way, so a failure comes
    /// back as a warning for the response instead of an error.
    pub fn index_saved(&self, vault: &VaultProfile, rel_paths: &[String]) -> Option<String> {
        self.index_paths(vault, rel_paths)
            .err()
            .map(|err| format!("Saved, but the search index was not updated: {err:#}"))
    }

    fn sync_paths_with_stats(
        &self,
        vault: &VaultProfile,
        rel_paths: &[String],
        removed_dir_prefixes: &[String],
        with_stats: bool,
    ) -> Result<PathSyncOutcome> {
        let start = Instant::now();
        let vault_id = vault.id.as_str();
        let candidate_paths =
            self.collect_candidate_paths(vault_id, rel_paths, removed_dir_prefixes)?;

        if candidate_paths.is_empty() {
            let stats = if with_stats {
                self.index_stats(vault, 0, 0, 0, start.elapsed().as_millis() as u64)?
            } else {
                IndexStats::default()
            };
            return Ok(PathSyncOutcome {
                stats,
                locked_paths: Vec::new(),
            });
        }

        let canonical_root = fs::canonicalize(&vault.path).ok();
        let inspection = inspect_candidate_paths_on_disk(
            &vault.path,
            canonical_root.as_deref(),
            &candidate_paths,
        );

        // Fast path: single live Markdown create/modify -> directly reuse `upsert_single_note`.
        if inspection.removed_paths.is_empty() && inspection.live_notes.len() == 1 {
            return self.sync_single_live_note_fast_path(
                vault,
                &inspection.live_notes[0],
                candidate_paths.len(),
                inspection.locked_paths,
                start,
                with_stats,
            );
        }

        self.apply_path_sync_batch(
            vault,
            candidate_paths.len(),
            &inspection.removed_paths,
            &inspection.live_notes,
            inspection.locked_paths,
            start,
            with_stats,
        )
    }

    fn collect_candidate_paths(
        &self,
        vault_id: &str,
        rel_paths: &[String],
        removed_dir_prefixes: &[String],
    ) -> Result<Vec<String>> {
        let mut candidate_paths: Vec<String> = Vec::with_capacity(rel_paths.len());
        let mut seen_candidates: HashSet<String> = HashSet::new();
        for rp in rel_paths {
            let clean = rp
                .trim()
                .replace('\\', "/")
                .trim_start_matches('/')
                .to_string();
            if !clean.is_empty() && seen_candidates.insert(clean.clone()) {
                candidate_paths.push(clean);
            }
        }

        // Expand any removed/renamed-away directory prefixes against indexed notes in SQLite.
        if !removed_dir_prefixes.is_empty() {
            let conn = self.read_conn()?;
            let mut stmt = if cfg!(windows) {
                conn.prepare_cached(
                    "SELECT rel_path FROM notes
                     WHERE vault_id = ?1 AND (LOWER(folder) = LOWER(?2) OR LOWER(folder) LIKE LOWER(?3))",
                )?
            } else {
                conn.prepare_cached(
                    "SELECT rel_path FROM notes
                     WHERE vault_id = ?1 AND (folder = ?2 OR folder LIKE ?3)",
                )?
            };
            for prefix in removed_dir_prefixes {
                let p = prefix
                    .trim()
                    .replace('\\', "/")
                    .trim_matches('/')
                    .to_string();
                if p.is_empty() {
                    continue;
                }
                let like_pat = format!("{p}/%");
                let rows =
                    stmt.query_map(params![vault_id, p, like_pat], |r| r.get::<_, String>(0))?;
                for r in rows {
                    let rp = r?;
                    if seen_candidates.insert(rp.clone()) {
                        candidate_paths.push(rp);
                    }
                }
            }
        }

        Ok(candidate_paths)
    }

    fn sync_single_live_note_fast_path(
        &self,
        vault: &VaultProfile,
        note: &LiveNoteDisk,
        scanned_count: usize,
        locked_paths: Vec<String>,
        start: Instant,
        with_stats: bool,
    ) -> Result<PathSyncOutcome> {
        let unchanged = {
            let conn = self
                .conn
                .lock()
                .map_err(|_| anyhow!("Storage lock poisoned"))?;
            conn.query_row(
                "SELECT mtime_ms, mtime_ns, size_bytes, content_hash
                 FROM notes WHERE vault_id = ?1 AND rel_path = ?2",
                params![vault.id.as_str(), note.rel_path],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()?
            .is_some_and(|(ms, ns, sz, hash)| {
                ms == note.mtime_ms
                    && ns == note.mtime_ns
                    && sz == note.size_bytes
                    && hash == note.content_hash
            })
        };
        let updated = if unchanged {
            0
        } else {
            self.upsert_single_note(
                vault,
                &note.rel_path,
                &note.raw,
                note.mtime_ms,
                note.size_bytes,
            )?;
            1
        };
        let stats = if with_stats {
            self.index_stats(
                vault,
                scanned_count,
                updated,
                0,
                start.elapsed().as_millis() as u64,
            )?
        } else {
            IndexStats::default()
        };
        Ok(PathSyncOutcome {
            stats,
            locked_paths,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_path_sync_batch(
        &self,
        vault: &VaultProfile,
        scanned_count: usize,
        removed_paths: &[String],
        live_notes: &[LiveNoteDisk],
        locked_paths: Vec<String>,
        start: Instant,
        with_stats: bool,
    ) -> Result<PathSyncOutcome> {
        let vault_id = vault.id.as_str();
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("Storage lock poisoned"))?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let mut updated_count = 0usize;
        let mut removed_count = 0usize;
        let mut affected_sources: HashSet<String> = HashSet::new();
        let mut affected_targets: HashSet<String> = HashSet::new();
        let mut stem_candidates: HashSet<String> = HashSet::new();

        for rel in removed_paths {
            // A deleted note's stem and aliases may now name another note, or fewer of them.
            if let Some(aliases) = delete_note_in_tx(&tx, vault_id, rel)? {
                removed_count += 1;
                affected_targets.insert(rel.clone());
                stem_candidates.insert(note_name_key(rel));
                insert_alias_names(&mut stem_candidates, &aliases);
            }
        }

        for note in live_notes {
            let prev: Option<(i64, i64, i64, String, bool, String)> = tx
                .query_row(
                    "SELECT mtime_ms, mtime_ns, size_bytes, content_hash, is_bookmarked, aliases_json
                     FROM notes WHERE vault_id = ?1 AND rel_path = ?2",
                    params![vault_id, note.rel_path],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, i64>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, i64>(4)? != 0,
                            r.get::<_, String>(5)?,
                        ))
                    },
                )
                .optional()?;

            if let Some((ms, ns, sz, ref hash, _, _)) = prev {
                if ms == note.mtime_ms
                    && ns == note.mtime_ns
                    && sz == note.size_bytes
                    && *hash == note.content_hash
                {
                    continue;
                }
            }

            let is_new = prev.is_none();
            let is_bookmarked = prev.as_ref().map(|t| t.4).unwrap_or(false);
            let prev_aliases_json = prev.map(|t| t.5);
            let title = title_from_rel_path(&note.rel_path);
            let folder = folder_from_rel_path(&note.rel_path);
            let parsed = parse_markdown(&note.rel_path, &title, &note.raw);
            let new_aliases_json =
                serde_json::to_string(&parsed.aliases).unwrap_or_else(|_| "[]".into());
            let aliases_changed = prev_aliases_json.as_deref() != Some(new_aliases_json.as_str());

            upsert_note_in_tx(
                &tx,
                vault_id,
                &note.rel_path,
                &title,
                &folder,
                &parsed,
                note.mtime_ms,
                note.mtime_ns,
                note.size_bytes,
                &note.content_hash,
                is_bookmarked,
                true,
            )?;

            updated_count += 1;
            affected_sources.insert(note.rel_path.clone());
            if is_new {
                stem_candidates.insert(note_name_key(&note.rel_path));
                insert_alias_names(&mut stem_candidates, &parsed.aliases);
            } else if aliases_changed {
                affected_targets.insert(note.rel_path.clone());
                let prev: Vec<String> = prev_aliases_json
                    .as_deref()
                    .and_then(|json| serde_json::from_str(json).ok())
                    .unwrap_or_default();
                insert_alias_names(&mut stem_candidates, &prev);
                insert_alias_names(&mut stem_candidates, &parsed.aliases);
            }
        }

        if updated_count > 0 || removed_count > 0 {
            resolve_affected_links_in_tx(
                &tx,
                vault_id,
                &affected_sources,
                &affected_targets,
                &stem_candidates,
            )?;
        }

        let stats = if with_stats {
            index_stats_on_conn(
                &tx,
                vault,
                scanned_count,
                updated_count,
                removed_count,
                start.elapsed().as_millis() as u64,
            )?
        } else {
            IndexStats::default()
        };
        tx.commit()?;

        Ok(PathSyncOutcome {
            stats,
            locked_paths,
        })
    }
}

fn inspect_candidate_paths_on_disk(
    vault_root: &Path,
    canonical_root: Option<&Path>,
    candidate_paths: &[String],
) -> DiskInspection {
    let mut live_notes: Vec<LiveNoteDisk> = Vec::new();
    let mut live_seen: HashSet<String> = HashSet::new();
    let mut removed_paths: Vec<String> = Vec::new();
    let mut removed_seen: HashSet<String> = HashSet::new();
    let mut locked_paths: Vec<String> = Vec::new();

    for rel in candidate_paths {
        let Ok(abs) = safe_vault_path(vault_root, rel) else {
            continue;
        };
        if has_symlink_component_in_vault(vault_root, rel) {
            if removed_seen.insert(rel.clone()) {
                removed_paths.push(rel.clone());
            }
            continue;
        }
        match fs::symlink_metadata(&abs) {
            Ok(meta) if meta.file_type().is_file() && !meta.file_type().is_symlink() => {
                // Detect case-only renames on case-insensitive filesystems (Windows/macOS).
                let disk_rel = if cfg!(windows) || cfg!(target_os = "macos") {
                    canonical_rel_path_in_vault(vault_root, canonical_root, &abs)
                        .unwrap_or_else(|| rel.clone())
                } else {
                    rel.clone()
                };
                if disk_rel != *rel && removed_seen.insert(rel.clone()) {
                    removed_paths.push(rel.clone());
                }
                if !live_seen.insert(disk_rel.clone()) {
                    continue;
                }
                let (mtime_ns, size_bytes) = file_mtime_ns_and_size(&abs);
                let mtime_ms = mtime_ns / 1_000_000;
                match fs::read(&abs) {
                    Ok(bytes) => {
                        let content_hash = content_sha256_hex(&bytes);
                        let raw = decode_utf8_lossy(bytes);
                        live_notes.push(LiveNoteDisk {
                            rel_path: disk_rel,
                            raw,
                            mtime_ms,
                            mtime_ns,
                            size_bytes,
                            content_hash,
                        });
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        if removed_seen.insert(disk_rel.clone()) {
                            removed_paths.push(disk_rel);
                        }
                    }
                    Err(_) => {
                        locked_paths.push(disk_rel);
                    }
                }
            }
            Ok(_) => {
                // Symlink or directory at note path: not an indexable regular file.
                if removed_seen.insert(rel.clone()) {
                    removed_paths.push(rel.clone());
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if removed_seen.insert(rel.clone()) {
                    removed_paths.push(rel.clone());
                }
            }
            Err(_) => {
                locked_paths.push(rel.clone());
            }
        }
    }

    DiskInspection {
        live_notes,
        removed_paths,
        locked_paths,
    }
}
