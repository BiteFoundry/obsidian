//! Incremental and full vault filesystem indexing into SQLite.

mod full;
mod paths;

use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, PoisonError,
    },
    time::{Duration, Instant},
};

use anyhow::{anyhow, Result};
use rusqlite::{params, OptionalExtension, TransactionBehavior};

use super::{
    tx::{
        index_stats_on_conn, insert_alias_names, resolve_affected_links_in_tx, upsert_note_in_tx,
    },
    Storage,
};
use crate::{
    config::VaultProfile,
    models::IndexStats,
    vault::{
        fs::{
            content_sha256_hex, file_mtime_ns_and_size, folder_from_rel_path, note_name_key,
            safe_vault_path, title_from_rel_path,
        },
        parser::parse_markdown,
    },
};

/// How long a request reuses the last successful scan of a vault no watcher keeps current.
const UNWATCHED_TTL: Duration = Duration::from_secs(1);

/// Which vaults a live watcher keeps current, and when each other vault was last scanned.
#[derive(Default)]
pub(crate) struct Freshness {
    watched: Mutex<HashSet<String>>,
    scanned_at: Mutex<HashMap<String, Arc<Mutex<Option<Instant>>>>>,
    pub(super) full_scans: AtomicU64,
}

impl Freshness {
    fn slot(&self, vault_id: &str) -> Arc<Mutex<Option<Instant>>> {
        let mut slots = self
            .scanned_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Arc::clone(slots.entry(vault_id.to_string()).or_default())
    }
}

impl Storage {
    /// Brings `vault` up to date before a server request. A vault a live watcher keeps current
    /// is never rescanned; any other vault is rescanned at most once per second, counted from
    /// its last successful scan. Concurrent requests for one vault share a single scan.
    pub fn sync_vault_if_stale(&self, vault: &VaultProfile) -> Result<()> {
        let watched = self
            .freshness
            .watched
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&vault.id);
        if watched {
            return Ok(());
        }
        let slot = self.freshness.slot(&vault.id);
        let mut scanned_at = slot.lock().unwrap_or_else(PoisonError::into_inner);
        if scanned_at.is_some_and(|at| at.elapsed() < UNWATCHED_TTL) {
            return Ok(());
        }
        let started = Instant::now();
        self.sync_vault(vault)?;
        *scanned_at = Some(started);
        Ok(())
    }

    /// Records whether a live watcher keeps `vault_id` current (set after its first index).
    pub(crate) fn set_watched(&self, vault_id: &str, watched: bool) {
        let mut set = self
            .freshness
            .watched
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if watched {
            set.insert(vault_id.to_string());
        } else {
            set.remove(vault_id);
        }
    }

    /// Full vault scans run through this storage so far (tests and benchmarks).
    #[doc(hidden)]
    pub fn full_scan_count(&self) -> u64 {
        self.freshness.full_scans.load(Ordering::Relaxed)
    }

    pub fn upsert_single_note(
        &self,
        vault: &VaultProfile,
        rel_path: &str,
        raw_markdown: &str,
        mtime_ms: i64,
        size_bytes: i64,
    ) -> Result<()> {
        let vault_id = vault.id.as_str();
        let title = title_from_rel_path(rel_path);
        let folder = folder_from_rel_path(rel_path);
        let parsed = parse_markdown(rel_path, &title, raw_markdown);
        let content_hash = content_sha256_hex(raw_markdown.as_bytes());
        let mtime_ns = safe_vault_path(&vault.path, rel_path)
            .ok()
            .filter(|p| p.is_file())
            .map(|p| file_mtime_ns_and_size(&p).0)
            .unwrap_or_else(|| mtime_ms.saturating_mul(1_000_000));

        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("Storage lock poisoned"))?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let prev: Option<(bool, String)> = tx
            .query_row(
                "SELECT is_bookmarked, aliases_json FROM notes WHERE vault_id = ?1 AND rel_path = ?2",
                params![vault_id, rel_path],
                |r| Ok((r.get::<_, i64>(0)? != 0, r.get::<_, String>(1)?)),
            )
            .optional()?;
        let is_new = prev.is_none();
        let is_bookmarked = prev.as_ref().map(|(bm, _)| *bm).unwrap_or(false);
        let prev_aliases_json = prev.map(|(_, aj)| aj);
        let new_aliases_json =
            serde_json::to_string(&parsed.aliases).unwrap_or_else(|_| "[]".into());
        let aliases_changed = prev_aliases_json.as_deref() != Some(new_aliases_json.as_str());

        upsert_note_in_tx(
            &tx,
            vault_id,
            rel_path,
            &title,
            &folder,
            &parsed,
            mtime_ms,
            mtime_ns,
            size_bytes,
            &content_hash,
            is_bookmarked,
            true,
        )?;

        let mut affected_sources = HashSet::new();
        affected_sources.insert(rel_path.to_string());
        let mut affected_targets = HashSet::new();
        if aliases_changed && !is_new {
            affected_targets.insert(rel_path.to_string());
        }
        let mut stem_candidates = HashSet::new();
        if is_new {
            stem_candidates.insert(note_name_key(rel_path));
            insert_alias_names(&mut stem_candidates, &parsed.aliases);
        } else if aliases_changed {
            let prev_aliases: Vec<String> = prev_aliases_json
                .as_deref()
                .and_then(|json| serde_json::from_str(json).ok())
                .unwrap_or_default();
            insert_alias_names(&mut stem_candidates, &prev_aliases);
            insert_alias_names(&mut stem_candidates, &parsed.aliases);
        }
        resolve_affected_links_in_tx(
            &tx,
            vault_id,
            &affected_sources,
            &affected_targets,
            &stem_candidates,
        )?;

        tx.commit()?;
        Ok(())
    }

    /// Returns lightweight aggregate `IndexStats` from SQLite without scanning the filesystem.
    pub fn index_stats(
        &self,
        vault: &VaultProfile,
        scanned: usize,
        updated: usize,
        removed: usize,
        elapsed_ms: u64,
    ) -> Result<IndexStats> {
        let conn = self.read_conn()?;
        index_stats_on_conn(&conn, vault, scanned, updated, removed, elapsed_ms)
    }

    /// Incrementally scans `vault.path` comparing `(mtime_ms, mtime_ns, size_bytes)` and content hash
    /// against SQLite. Skips unreadable/locked files without overwriting their last good index row,
    /// removes deleted notes, and refreshes wikilink resolutions.
    pub fn sync_vault(&self, vault: &VaultProfile) -> Result<IndexStats> {
        self.sync_vault_with_options(vault, false)
    }

    /// Explicit full verification scan (always verifies content hashes even on large vaults).
    pub fn reindex_vault(&self, vault: &VaultProfile) -> Result<IndexStats> {
        let started = Instant::now();
        let stats = self.sync_vault_with_options(vault, true)?;
        *self
            .freshness
            .slot(&vault.id)
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(started);
        Ok(stats)
    }
}
