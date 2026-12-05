//! Direct Obsidian Markdown filesystem engine:
//! - Recursive `.md` walker (skipping `.obsidian/`, `.git/`, `.trash/`, `node_modules/`)
//! - Case-insensitive shortest-path wikilink & alias resolution (matching Obsidian behavior)
//! - Attachment & image path resolution
//! - Safe atomic writes (`write_atomic`), surgical line-preserving checkbox toggles, `.trash/` deletes
//! - Daily Notes resolution & creation (reading `.obsidian/daily-notes.json` when present).

mod daily;
mod links;
mod resolve;
mod rewrite;
mod scan;
mod write;

#[cfg(test)]
mod tests;

pub(crate) use daily::note_identifier_keys;
pub use daily::{
    daily_note_settings, ensure_daily_note, format_moment_date, resolve_note_identifier,
    sanitize_note_filename, save_vault_attachment,
};
pub(crate) use links::{markdown_target_key, note_name_key, wikilink_target_key, VaultLinkIndex};
pub use links::{resolve_wikilink_from_source, resolve_wikilink_target};
pub use resolve::{
    extract_local_markdown_note_link, hydrate_parsed_note_links, resolve_attachment_path,
    resolve_markdown_link_from_source,
};
pub(crate) use resolve::{
    hydrate_parsed_note_links_indexed, is_local_attachment_dest, relativize_note_paths,
    remote_error_message, resolve_attachment_staged,
};
pub use rewrite::rewrite_wikilinks_for_move;
pub(crate) use rewrite::rewrite_wikilinks_for_move_paths;
pub use scan::{
    canonical_rel_path_in_vault, content_sha256_bytes, content_sha256_hex, file_mtime_and_size,
    file_mtime_ns_and_size, folder_from_rel_path, has_symlink_component_in_vault,
    inline_image_cache_key, is_html_file_path, is_ignored_dir_name, is_markdown_file_path,
    normalize_rel_path, rel_path_in_vault, safe_vault_path, scan_vault_html_files,
    scan_vault_html_subdir, scan_vault_markdown_files, scan_vault_markdown_files_report,
    scan_vault_markdown_subdir, title_from_rel_path, DiskNoteEntry, VaultHtmlFile, VaultScan,
};
pub use write::{
    append_to_note, append_to_note_under_heading, check_note_mtime, create_note, move_note,
    move_note_to_trash, overwrite_note, toggle_task_at_line, toggle_task_at_line_verified,
    update_note_frontmatter,
};
pub(crate) use write::{replace_note_text, vault_write_lock};
