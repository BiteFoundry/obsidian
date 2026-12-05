//! SQLite schema creation and index-version migrations powered by [`bitefoundry_sqlite`].

use anyhow::{Context, Result};
use bitefoundry_sqlite::{
    column_exists, ensure_fts5_table, run_migrations, user_version, FtsTokenizer, SqlitePool,
};
use rusqlite::{params, Connection, Transaction, TransactionBehavior};

use super::tx::{insert_note_aliases, link_target_key};
use crate::vault::fs::note_name_key;

const NOTES_FTS_COLUMNS: &[&str] = &[
    "vault_id UNINDEXED",
    "rel_path UNINDEXED",
    "title",
    "rel_path_text",
    "aliases",
    "tags",
    "body_plain",
];

pub(super) fn init_schema(pool: &SqlitePool) -> Result<FtsTokenizer> {
    let mut conn = pool.write_conn();
    // An up-to-date index needs no DDL, so concurrent CLI processes start without a write lock.
    if matches!(user_version(&conn), Ok(5)) && notes_fts_uses_trigram(&conn) {
        return Ok(FtsTokenizer::Trigram);
    }
    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS notes (
            vault_id TEXT NOT NULL,
            rel_path TEXT NOT NULL,
            title TEXT NOT NULL,
            folder TEXT NOT NULL,
            frontmatter_json TEXT NOT NULL DEFAULT '{}',
            aliases_json TEXT NOT NULL DEFAULT '[]',
            body_plain TEXT NOT NULL DEFAULT '',
            word_count INTEGER NOT NULL DEFAULT 0,
            mtime_ms INTEGER NOT NULL DEFAULT 0,
            mtime_ns INTEGER NOT NULL DEFAULT 0,
            size_bytes INTEGER NOT NULL DEFAULT 0,
            content_hash TEXT NOT NULL DEFAULT '',
            is_bookmarked INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (vault_id, rel_path)
        );

        CREATE TABLE IF NOT EXISTS links (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            vault_id TEXT NOT NULL,
            source_path TEXT NOT NULL,
            target_raw TEXT NOT NULL,
            target_resolved_path TEXT,
            alias TEXT,
            heading TEXT,
            is_embed INTEGER NOT NULL DEFAULT 0,
            link_kind TEXT NOT NULL DEFAULT 'wikilink'
        );
        CREATE INDEX IF NOT EXISTS idx_links_source ON links(vault_id, source_path);
        CREATE INDEX IF NOT EXISTS idx_links_target ON links(vault_id, target_resolved_path);

        CREATE TABLE IF NOT EXISTS tags (
            vault_id TEXT NOT NULL,
            note_path TEXT NOT NULL,
            tag TEXT NOT NULL,
            PRIMARY KEY (vault_id, note_path, tag)
        );
        CREATE INDEX IF NOT EXISTS idx_tags_tag ON tags(vault_id, tag);

        CREATE TABLE IF NOT EXISTS headings (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            vault_id TEXT NOT NULL,
            note_path TEXT NOT NULL,
            level INTEGER NOT NULL,
            text TEXT NOT NULL,
            line_no INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_headings_note ON headings(vault_id, note_path);

        CREATE TABLE IF NOT EXISTS tasks (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            vault_id TEXT NOT NULL,
            note_path TEXT NOT NULL,
            line_no INTEGER NOT NULL,
            text TEXT NOT NULL,
            checked INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS idx_tasks_note ON tasks(vault_id, note_path);
        ",
    )
    .context("Failed to initialize SQLite schema")?;

    // Forward-compatible column additions for legacy index.db files.
    ensure_column(&conn, "notes", "mtime_ns", "INTEGER NOT NULL DEFAULT 0")?;
    ensure_column(&conn, "notes", "content_hash", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(
        &conn,
        "links",
        "link_kind",
        "TEXT NOT NULL DEFAULT 'wikilink'",
    )?;

    let _ = ensure_fts5_table(&conn, "notes_fts", NOTES_FTS_COLUMNS, None, None)
        .context("Failed to initialize notes_fts virtual table")?;

    // Schema version bumps trigger safe automatic migrations when upgrading an older index.db:
    // v1: frontmatter parser
    // v2: source-relative wikilink, parser boundaries & local Markdown links (OBS-02/05/06)
    // v3: FTS5 trigram tokenizer + notes.rowid-mirrored FTS5 deletes (O(N^2) -> O(log N))
    // v4: idx_notes_vault_sort serves the note list ORDER BY
    // v5: name, alias and link-target keys let one link or note reference resolve by index
    run_migrations(
        &mut conn,
        &[
            (1, migrate_v1),
            (2, migrate_v2),
            (3, migrate_v3),
            (4, migrate_v4),
            (5, migrate_v5),
        ],
    )?;

    // Repair an existing v3 DB whose `notes_fts` table was left with a legacy tokenizer.
    let mut tokenizer = ensure_fts5_table(&conn, "notes_fts", NOTES_FTS_COLUMNS, None, None)?;
    if tokenizer != FtsTokenizer::Trigram {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tokenizer = rebuild_notes_fts(&tx)?;
        tx.commit()?;
    }

    Ok(tokenizer)
}

fn notes_fts_uses_trigram(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'notes_fts'",
        [],
        |r| r.get::<_, String>(0),
    )
    .is_ok_and(|sql| sql.to_ascii_lowercase().contains("trigram"))
}

fn ensure_column(conn: &Connection, table: &str, col: &str, decl: &str) -> Result<()> {
    if !column_exists(conn, table, col)? {
        conn.execute(&format!("ALTER TABLE {table} ADD COLUMN {col} {decl}"), [])?;
    }
    Ok(())
}

fn migrate_v1(_tx: &Transaction<'_>) -> Result<()> {
    Ok(())
}

fn migrate_v2(tx: &Transaction<'_>) -> Result<()> {
    tx.execute(
        "UPDATE notes SET mtime_ms = -1, mtime_ns = -1, content_hash = ''",
        [],
    )?;
    Ok(())
}

fn migrate_v3(tx: &Transaction<'_>) -> Result<()> {
    let _ = rebuild_notes_fts(tx)?;
    Ok(())
}

fn migrate_v4(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_notes_vault_sort
         ON notes(vault_id, LOWER(folder), LOWER(title), rel_path);",
    )?;
    Ok(())
}

/// Adds the lookup keys and backfills them from the stored rows with the indexer's own key
/// functions, so an upgraded index resolves without a rescan. Safe to rerun on a rewound version.
fn migrate_v5(tx: &Transaction<'_>) -> Result<()> {
    ensure_column(tx, "notes", "stem_lower", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(tx, "links", "target_key", "TEXT")?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS note_aliases (
            vault_id TEXT NOT NULL,
            alias_lower TEXT NOT NULL,
            note_path TEXT NOT NULL,
            PRIMARY KEY (vault_id, alias_lower, note_path)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS idx_note_aliases_note ON note_aliases(vault_id, note_path);
         DELETE FROM note_aliases;",
    )?;

    let notes: Vec<(i64, String, String, String)> = tx
        .prepare("SELECT rowid, vault_id, rel_path, aliases_json FROM notes")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut set_stem = tx.prepare("UPDATE notes SET stem_lower = ?1 WHERE rowid = ?2")?;
    for (rowid, vault_id, rel_path, aliases_json) in notes {
        set_stem.execute(params![note_name_key(&rel_path), rowid])?;
        let aliases: Vec<String> = serde_json::from_str(&aliases_json).unwrap_or_default();
        insert_note_aliases(tx, &vault_id, &rel_path, &aliases)?;
    }

    let links: Vec<(i64, String, String)> = tx
        .prepare("SELECT id, target_raw, link_kind FROM links")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut set_key = tx.prepare("UPDATE links SET target_key = ?1 WHERE id = ?2")?;
    for (id, target_raw, link_kind) in links {
        set_key.execute(params![link_target_key(&link_kind, &target_raw), id])?;
    }

    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_notes_stem ON notes(vault_id, stem_lower);
         CREATE INDEX IF NOT EXISTS idx_links_target_key ON links(vault_id, target_key);",
    )?;
    Ok(())
}

fn rebuild_notes_fts(tx: &Transaction<'_>) -> Result<FtsTokenizer> {
    tx.execute_batch("DROP TABLE IF EXISTS notes_fts;")?;
    let tok = ensure_fts5_table(tx, "notes_fts", NOTES_FTS_COLUMNS, None, None)?;

    let mut stmt = tx.prepare(
        "SELECT n.rowid, n.vault_id, n.rel_path, n.title, n.aliases_json, n.body_plain,
                COALESCE((
                    SELECT GROUP_CONCAT(t.tag, ' ')
                    FROM tags t
                    WHERE t.vault_id = n.vault_id AND t.note_path = n.rel_path
                ), '')
         FROM notes n",
    )?;
    let existing_rows: Vec<(i64, String, String, String, String, String, String)> = stmt
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    drop(stmt);

    if !existing_rows.is_empty() {
        let mut ins = tx.prepare_cached(
            "INSERT INTO notes_fts (rowid, vault_id, rel_path, title, rel_path_text, aliases, tags, body_plain)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?;
        for (rowid, vid, rp, title, aliases_json, body_plain, tags_text) in existing_rows {
            let aliases_text = if aliases_json == "[]" {
                String::new()
            } else {
                serde_json::from_str::<Vec<String>>(&aliases_json)
                    .unwrap_or_default()
                    .join(" ")
            };
            ins.execute(rusqlite::params![
                rowid,
                vid,
                rp,
                title,
                rp,
                aliases_text,
                tags_text,
                body_plain,
            ])?;
        }
    }
    Ok(tok)
}
