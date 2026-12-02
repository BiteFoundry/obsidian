//! SQLite WAL + FTS5 Knowledge Graph Index (`notes`, `links`, `tags`, `headings`, `tasks`, `notes_fts`).
//!
//! Features:
//! - WAL mode + bounded reader pool via [`bitefoundry_sqlite::SqlitePool`], scoped by `vault_id`
//! - Fast incremental filesystem scanner (`mtime_ms` + `size_bytes` diff)
//! - Instant Backlinks (with snippet context), Outgoing Links, Unresolved Links, Orphans, and Local/Global BFS Graph
//! - FTS5 full-text search with automatic Korean/CJK `<3` char `LIKE` fallback.

mod graph;
mod notes;
mod schema;
mod search;
mod sync;
mod tags_tasks;
mod tx;

#[cfg(test)]
mod tests;

pub use search::should_use_short_cjk_like;

use std::{
    collections::HashMap,
    fmt::Write as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{anyhow, Result};
use bitefoundry_sqlite::{FtsTokenizer, ReadConnGuard, SqlitePool};
use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};

use crate::{config::ensure_parent, models::IndexStats};

/// Indexed note paths paired with frontmatter aliases keyed by `rel_path`.
pub type VaultPathsAndAliases = (Vec<String>, HashMap<String, Vec<String>>);

/// Result of an incremental path-scoped sync batch.
#[derive(Debug, Clone, Default)]
pub struct PathSyncOutcome {
    pub stats: IndexStats,
    pub locked_paths: Vec<String>,
}

#[derive(Clone)]
pub struct Storage {
    pub(super) pool: SqlitePool,
    pub(super) conn: Arc<Mutex<Connection>>,
    pub(super) fts_tokenizer: FtsTokenizer,
}

impl Storage {
    pub fn open(path: &Path) -> Result<Self> {
        ensure_parent(path)?;
        match SqlitePool::open(path).and_then(Self::from_pool) {
            Err(err) if bitefoundry_sqlite::is_corruption_error(&err) && path.exists() => {
                let timestamp = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis();
                let mut backup = path.as_os_str().to_os_string();
                backup.push(format!(".corrupt-{timestamp}"));
                let backup = PathBuf::from(backup);
                if std::fs::rename(path, &backup).is_err() {
                    return Err(err);
                }
                for suffix in ["-wal", "-shm"] {
                    let mut original_sidecar = path.as_os_str().to_os_string();
                    let mut backup_sidecar = backup.as_os_str().to_os_string();
                    original_sidecar.push(suffix);
                    backup_sidecar.push(suffix);
                    let _ = std::fs::rename(original_sidecar, backup_sidecar);
                }
                eprintln!(
                    "Warning: moved corrupt SQLite index to {}; opening a fresh index.",
                    backup.display()
                );
                SqlitePool::open(path).and_then(Self::from_pool)
            }
            result => result,
        }
    }

    pub fn open_default() -> Result<Self> {
        Self::open(&crate::config::db_path())
    }

    pub fn open_in_memory() -> Result<Self> {
        let pool = SqlitePool::open_in_memory()?;
        Self::from_pool(pool)
    }

    fn from_pool(pool: SqlitePool) -> Result<Self> {
        let conn = Arc::clone(pool.writer());
        let fts_tokenizer = schema::init_schema(&pool)?;
        Ok(Self {
            pool,
            conn,
            fts_tokenizer,
        })
    }

    pub(super) fn read_conn(&self) -> Result<ReadConnGuard<'_>> {
        self.pool.read_conn()
    }

    pub fn data_version(&self) -> Result<i64> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("Storage lock poisoned"))?;
        let ver: i64 = conn.query_row("PRAGMA data_version", [], |r| r.get(0))?;
        Ok(ver)
    }

    /// Computes a deterministic fingerprint of the vault's indexed note state in SQLite,
    /// allowing long-lived watchers to detect cross-process updates (e.g. CLI/HTTP/MCP/Daemon).
    pub fn vault_index_fingerprint(&self, vault_id: &str) -> Result<String> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(
            "SELECT rel_path, mtime_ms, mtime_ns, size_bytes, word_count, is_bookmarked, content_hash
             FROM notes
             WHERE vault_id = ?1
             ORDER BY rel_path ASC",
        )?;
        let mut hasher = Sha256::new();
        let mut row_buf = String::with_capacity(256);
        let mut rows = stmt.query(params![vault_id])?;
        while let Some(r) = rows.next()? {
            let rp = r.get_ref(0)?.as_str()?;
            let mt_ms: i64 = r.get(1)?;
            let mt_ns: i64 = r.get(2)?;
            let sz: i64 = r.get(3)?;
            let wc: i64 = r.get(4)?;
            let bm: i64 = r.get(5)?;
            let hash = r.get_ref(6)?.as_str()?;
            row_buf.clear();
            let _ = writeln!(row_buf, "{rp}:{mt_ms}:{mt_ns}:{sz}:{wc}:{bm}:{hash}");
            hasher.update(row_buf.as_bytes());
        }
        Ok(crate::hex_encode(hasher.finalize()))
    }

    /// Marks a single note's cached `mtime_ms` stale so the next `sync_vault` unconditionally re-indexes it.
    pub fn invalidate_note_mtime(&self, vault_id: &str, rel_path: &str) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow!("Storage lock poisoned"))?;
        conn.prepare_cached(
            "UPDATE notes SET mtime_ms = -1, mtime_ns = -1, content_hash = '' WHERE vault_id = ?1 AND rel_path = ?2",
        )?
        .execute(params![vault_id, rel_path])?;
        Ok(())
    }
}
