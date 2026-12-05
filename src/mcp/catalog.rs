//! MCP tool catalog definitions (21 Obsidian vault tools) using [`bitefoundry_mcp`].

use bitefoundry_mcp::{McpToolDef, ToolAnnotations};
use serde_json::{json, Value};

const VAULT_DESC: &str = "Optional registered vault name, ID, or path (see list_vaults). Unregistered directories are rejected.";
const IF_MTIME_DESC: &str = "Optional mtime_ms from read_note. If the note changed since, nothing is written and a conflict error is returned.";

fn read_tool(name: &str, title: &str, description: &str, input_schema: Value) -> McpToolDef {
    McpToolDef::read_only(name, description, input_schema).with_annotations(
        ToolAnnotations::read_only()
            .with_title(title)
            .with_open_world(false),
    )
}

fn write_tool(
    name: &str,
    title: &str,
    idempotent: bool,
    description: &str,
    input_schema: Value,
) -> McpToolDef {
    McpToolDef::write(name, description, input_schema).with_annotations(
        ToolAnnotations::write()
            .with_title(title)
            .with_idempotent(idempotent)
            .with_open_world(false),
    )
}

fn destructive_tool(
    name: &str,
    title: &str,
    idempotent: bool,
    description: &str,
    input_schema: Value,
) -> McpToolDef {
    McpToolDef::destructive(name, description, input_schema).with_annotations(
        ToolAnnotations::destructive()
            .with_title(title)
            .with_idempotent(idempotent)
            .with_open_world(false),
    )
}

pub(super) fn tool_defs() -> Vec<McpToolDef> {
    let mut defs = Vec::with_capacity(21);
    defs.extend(note_crud_tools());
    defs.extend(graph_and_tag_tools());
    defs.extend(task_and_vault_tools());
    defs
}

fn note_crud_tools() -> Vec<McpToolDef> {
    vec![
        read_tool(
            "list_vaults",
            "List Vaults",
            "List registered and auto-discovered vaults with indexed note counts. Reads the index only, so it is fast; a vault that was never indexed shows 0.",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
        ),
        read_tool(
            "search_notes",
            "Search Notes",
            "Search notes across a vault using SQLite FTS5. Korean/CJK queries also match inside longer words (substring scan).",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search query. Words are ANDed; uppercase OR separates alternatives; tag:x (incl. nested), path:x, -x excludes; quote exact phrases." },
                    "limit": { "type": "integer", "description": "Maximum results 1..200 (default 20). Out-of-range values are clamped; the response reports the limit used and has_more." },
                    "vault": { "type": "string", "description": VAULT_DESC }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        ),
        read_tool(
            "read_note",
            "Read Note",
            "Read a Markdown note. Returns a compact object by default; pass compact:false for all metadata (including is_bookmarked, size_bytes, images, md_links), or pass fields to project specific fields (e.g. frontmatter, frontmatter.<key>, tasks, backlinks, body) without fetching the full body.",
            json!({
                "type": "object",
                "properties": {
                    "note": { "type": "string", "description": "Relative path, note title, or alias." },
                    "compact": { "type": "boolean", "description": "Default true: return rel_path, title, raw_markdown, mtime_ms, omitted (including frontmatter_keys), and hint. Set false for full metadata including frontmatter, tags, headings, tasks, md_links, images, is_bookmarked, size_bytes, backlinks, and outgoing links." },
                    "fields": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional selective field projection (e.g. frontmatter, frontmatter.<key>, folder, tags, aliases, word_count, size_bytes, is_bookmarked, mtime_ms, headings, tasks, backlinks, outgoing_links, images, md_links, body, raw_markdown). Unknown or absent keys are reported in missing_fields."
                    },
                    "vault": { "type": "string", "description": VAULT_DESC }
                },
                "required": ["note"],
                "additionalProperties": false
            }),
        ),
        read_tool(
            "list_notes",
            "List Notes",
            "List notes in the active vault, optionally filtered by folder prefix.",
            json!({
                "type": "object",
                "properties": {
                    "folder": { "type": "string", "description": "Optional folder prefix filter." },
                    "limit": { "type": "integer", "description": "Page size 1..500 (default 50)." },
                    "cursor": { "type": "string", "description": "next_cursor from the previous page." },
                    "vault": { "type": "string", "description": VAULT_DESC }
                },
                "additionalProperties": false
            }),
        ),
        write_tool(
            "create_note",
            "Create Note",
            false,
            "Create a new Markdown note atomically with optional folder, initial content, and YAML frontmatter tags.",
            json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "Note title or filename." },
                    "folder": { "type": "string", "description": "Optional target folder relative to vault root." },
                    "content": { "type": "string", "description": "Optional Markdown content." },
                    "tags": { "type": "array", "items": { "type": "string" }, "description": "Optional frontmatter tags." },
                    "vault": { "type": "string", "description": VAULT_DESC }
                },
                "required": ["title"],
                "additionalProperties": false
            }),
        ),
        write_tool(
            "append_note",
            "Append to Note",
            false,
            "Append Markdown text, checklist items, or callouts atomically to an existing note.",
            json!({
                "type": "object",
                "properties": {
                    "note": { "type": "string", "description": "Relative path, note title, or alias." },
                    "text": { "type": "string", "description": "Markdown text to append." },
                    "heading": { "type": "string", "description": "Optional heading title (e.g. 'Log' or '## Log') to append under instead of EOF" },
                    "vault": { "type": "string", "description": VAULT_DESC }
                },
                "required": ["note", "text"],
                "additionalProperties": false
            }),
        ),
        write_tool(
            "replace_note_text",
            "Replace Note Text",
            false,
            "Replace a literal string only when it occurs exactly once in the Markdown body. Return the match count and whether the replacement ran.",
            json!({
                "type": "object",
                "properties": {
                    "note": { "type": "string", "description": "Relative path, note title, or alias." },
                    "find": { "type": "string", "minLength": 1, "description": "Exact text to find, including spacing and line endings." },
                    "replace": { "type": "string", "description": "Replacement text. Use an empty string to delete the match." },
                    "if_mtime": { "type": "integer", "description": IF_MTIME_DESC },
                    "vault": { "type": "string", "description": VAULT_DESC }
                },
                "required": ["note", "find", "replace"],
                "additionalProperties": false
            }),
        ),
        // `overwrite: true` is the approval, so no second `confirm` is asked for.
        destructive_tool(
            "write_note",
            "Write Note",
            false,
            "Replace the whole content of an existing note (frontmatter included). Requires overwrite: true. The previous content is first copied to .trash/ (backup_path). Use create_note for a new note.",
            json!({
                "type": "object",
                "properties": {
                    "note": { "type": "string", "description": "Relative path, note title, or alias of an existing note." },
                    "content": { "type": "string", "description": "The note's new full Markdown content." },
                    "overwrite": { "type": "boolean", "description": "Must be true to replace the note's content." },
                    "if_mtime": { "type": "integer", "description": IF_MTIME_DESC },
                    "vault": { "type": "string", "description": VAULT_DESC }
                },
                "required": ["note", "content", "overwrite"],
                "additionalProperties": false
            }),
        )
        .with_requires_confirm(false),
        write_tool(
            "update_frontmatter",
            "Update Frontmatter",
            true,
            "Upsert or remove (null) YAML frontmatter properties on an existing note while preserving its body.",
            json!({
                "type": "object",
                "properties": {
                    "note": { "type": "string", "description": "Relative path, note title, or alias." },
                    "properties": { "type": "object", "description": "Key-value pairs to merge into YAML frontmatter (null removes key)." },
                    "if_mtime": { "type": "integer", "description": IF_MTIME_DESC },
                    "vault": { "type": "string", "description": VAULT_DESC }
                },
                "required": ["note", "properties"],
                "additionalProperties": false
            }),
        ),
        destructive_tool(
            "delete_note",
            "Delete Note",
            true,
            "Safely move a note to the vault's .trash/ directory. Requires confirm: true.",
            json!({
                "type": "object",
                "properties": {
                    "note": { "type": "string", "description": "Relative path, note title, or alias." },
                    "confirm": { "type": "boolean", "description": "Must be true to execute deletion to .trash/." },
                    "vault": { "type": "string", "description": VAULT_DESC }
                },
                "required": ["note", "confirm"],
                "additionalProperties": false
            }),
        ),
        write_tool(
            "daily_note",
            "Daily Note",
            false,
            "Open or create today's Daily Note (or a specific YYYY-MM-DD date) and optionally append text. Calls with non-empty append return a receipt (rel_path, created, appended, hint); calls without append return the note body. For full metadata call read_note with the returned rel_path and compact:false. Each call with append appends again.",
            json!({
                "type": "object",
                "properties": {
                    "date": { "type": "string", "description": "Optional date string (e.g. 2026-11-20)." },
                    "append": { "type": "string", "description": "Optional text to append to the daily note." },
                    "vault": { "type": "string", "description": VAULT_DESC }
                },
                "additionalProperties": false
            }),
        ),
    ]
}

fn graph_and_tag_tools() -> Vec<McpToolDef> {
    vec![
        read_tool(
            "get_backlinks",
            "Get Backlinks",
            "Return all incoming linked mentions (backlinks) to a note with surrounding context snippets.",
            json!({
                "type": "object",
                "properties": {
                    "note": { "type": "string", "description": "Target note path, title, or alias." },
                    "vault": { "type": "string", "description": VAULT_DESC }
                },
                "required": ["note"],
                "additionalProperties": false
            }),
        ),
        read_tool(
            "get_outgoing_links",
            "Get Outgoing Links",
            "Return all outgoing wikilinks and embeds from a note, including resolved and unresolved targets. Each entry has a status: resolved, attachment, ambiguous, or missing.",
            json!({
                "type": "object",
                "properties": {
                    "note": { "type": "string", "description": "Source note path, title, or alias." },
                    "vault": { "type": "string", "description": VAULT_DESC }
                },
                "required": ["note"],
                "additionalProperties": false
            }),
        ),
        read_tool(
            "get_local_graph",
            "Get Local Graph",
            "Return the local BFS knowledge graph around a note (or the full vault graph when note is omitted). Omitting note returns the whole-vault graph, which is large and slow on big vaults; pass note and a small depth when possible.",
            json!({
                "type": "object",
                "properties": {
                    "note": { "type": "string", "description": "Optional center note path, title, or alias." },
                    "depth": { "type": "integer", "description": "Neighborhood hop depth 1..5 (default 2; other values are clamped and the result reports the depth used)." },
                    "vault": { "type": "string", "description": VAULT_DESC }
                },
                "additionalProperties": false
            }),
        ),
        read_tool(
            "list_tags",
            "List Tags",
            "List all inline and frontmatter tags in the vault with note counts. Aggregates over the whole vault.",
            json!({
                "type": "object",
                "properties": {
                    "vault": { "type": "string", "description": VAULT_DESC }
                },
                "additionalProperties": false
            }),
        ),
        read_tool(
            "find_by_tag",
            "Find Notes by Tag",
            "Find all notes containing a tag (including nested subtags like #project/q4).",
            json!({
                "type": "object",
                "properties": {
                    "tag": { "type": "string", "description": "Tag name with or without leading #." },
                    "vault": { "type": "string", "description": VAULT_DESC }
                },
                "required": ["tag"],
                "additionalProperties": false
            }),
        ),
    ]
}

fn task_and_vault_tools() -> Vec<McpToolDef> {
    vec![
        read_tool(
            "list_tasks",
            "List Tasks",
            "List Markdown checklist tasks across the vault or within a single note.",
            json!({
                "type": "object",
                "properties": {
                    "status": { "type": "string", "enum": ["all", "open", "done"], "description": "Filter by task status." },
                    "note": { "type": "string", "description": "Optional note filter." },
                    "limit": { "type": "integer", "description": "Page size 1..500 (default 50)." },
                    "cursor": { "type": "string", "description": "next_cursor from the previous page." },
                    "vault": { "type": "string", "description": VAULT_DESC }
                },
                "additionalProperties": false
            }),
        ),
        write_tool(
            "toggle_task",
            "Toggle Task",
            false,
            "Surgically toggle a Markdown checkbox (- [ ] <-> - [x]) at an exact 1-based line number, optionally verifying expected text/state to guard against shifted lines.",
            json!({
                "type": "object",
                "properties": {
                    "note": { "type": "string", "description": "Note path, title, or alias." },
                    "line": { "type": "integer", "description": "1-based line number of the task checkbox." },
                    "expected_text": { "type": "string", "description": "Optional expected task text at this line; refuses toggle on mismatch." },
                    "expected_checked": { "type": "boolean", "description": "Optional expected current checked state; refuses toggle on mismatch." },
                    "expected_mtime_ms": { "type": "integer", "description": "Optional expected note mtime_ms; refuses toggle if file changed." },
                    "vault": { "type": "string", "description": VAULT_DESC }
                },
                "required": ["note", "line"],
                "additionalProperties": false
            }),
        ),
        read_tool(
            "find_orphans",
            "Find Orphan Notes",
            "Find orphan notes that have zero incoming backlinks and zero outgoing wikilinks. Reads the whole note index; cost grows with vault size and the result is not paginated.",
            json!({
                "type": "object",
                "properties": {
                    "vault": { "type": "string", "description": VAULT_DESC }
                },
                "additionalProperties": false
            }),
        ),
        write_tool(
            "reindex_vault",
            "Reindex Vault",
            true,
            "Force a full verification rescan: re-reads and hashes every note and rebuilds link resolution. Slow on large vaults. Rarely needed: the launch vault is watched for changes and other vaults are rescanned when used.",
            json!({
                "type": "object",
                "properties": {
                    "vault": { "type": "string", "description": VAULT_DESC }
                },
                "additionalProperties": false
            }),
        ),
        write_tool(
            "move_note",
            "Move Note",
            false,
            "Move or rename a note within its vault and update incoming wikilinks that need a new target.",
            json!({
                "type": "object",
                "properties": {
                    "src": { "type": "string", "description": "Source note path relative to the vault, title, or alias." },
                    "dst": { "type": "string", "description": "Destination path relative to the same vault, including the new filename. The .md extension is optional." },
                    "vault": { "type": "string", "description": VAULT_DESC }
                },
                "required": ["src", "dst"],
                "additionalProperties": false
            }),
        ),
    ]
}
