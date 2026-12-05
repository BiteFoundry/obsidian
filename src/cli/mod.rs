//! Clap CLI definition & command executor for `bitefoundry-obsidian`.

mod args;
mod normalize;
mod notes;
mod query;
mod vaults;

#[cfg(test)]
mod tests;

pub use args::{Cli, Commands, DaemonCmd, NotesCmd, VaultsCmd};

use anyhow::Result;
use bitefoundry_runtime::cli::read_text_input;

use crate::{
    config::AppConfig, mcp::McpServer, serve, shell_alias, storage::Storage, tui, updater,
    vault::resolve_active_vault,
};

pub async fn run(cli: Cli) -> Result<()> {
    updater::cleanup_stale_old_binary();
    let cfg = AppConfig::load();

    match cli.command {
        None => {
            let vault = resolve_active_vault(&cfg, cli.vault.as_deref())?;
            let storage = Storage::open_default()?;
            tui::run_tui_with_options(cfg, vault, storage, cli.theme.as_deref(), cli.no_nerd_fonts)
                .await
        }
        Some(Commands::Vaults { action }) => {
            vaults::handle_vaults(&cfg, cli.vault.as_deref(), cli.json, action)
        }
        Some(Commands::Init { dir, minimal }) => vaults::handle_init(cli.json, dir, minimal),
        Some(Commands::Reindex) => vaults::handle_reindex(&cfg, cli.vault.as_deref(), cli.json),
        Some(Commands::Search { query, limit }) => {
            query::handle_search(&cfg, cli.vault.as_deref(), cli.json, query, limit)
        }
        Some(Commands::Notes { action }) => notes::handle_notes(
            &cfg,
            cli.vault.as_deref(),
            cli.json,
            cli.theme.as_deref(),
            cli.no_nerd_fonts,
            action,
        ),
        Some(Commands::Daily {
            date,
            append,
            append_file,
            full,
            print,
            pager,
        }) => notes::handle_daily(
            &cfg,
            cli.vault.as_deref(),
            cli.json,
            cli.theme.as_deref(),
            cli.no_nerd_fonts,
            date,
            read_text_input(append.as_deref(), append_file.as_deref())?,
            full,
            print,
            pager,
        ),
        Some(Commands::Backlinks { note }) => {
            query::handle_backlinks(&cfg, cli.vault.as_deref(), cli.json, note)
        }
        Some(Commands::Links { note }) => {
            query::handle_links(&cfg, cli.vault.as_deref(), cli.json, note)
        }
        Some(Commands::Graph { note, depth }) => {
            query::handle_graph(&cfg, cli.vault.as_deref(), cli.json, note, depth)
        }
        Some(Commands::Orphans) => query::handle_orphans(&cfg, cli.vault.as_deref(), cli.json),
        Some(Commands::Tags { tag }) => {
            query::handle_tags(&cfg, cli.vault.as_deref(), cli.json, tag)
        }
        Some(Commands::Tasks {
            open,
            done,
            note,
            limit,
            cursor,
            all,
        }) => query::handle_tasks(
            &cfg,
            cli.vault.as_deref(),
            cli.json,
            open,
            done,
            note,
            limit,
            cursor,
            all,
        ),
        Some(Commands::ToggleTask {
            note,
            line,
            expected_text,
            expected_checked,
        }) => query::handle_toggle_task(
            &cfg,
            cli.vault.as_deref(),
            cli.json,
            note,
            line,
            expected_text,
            expected_checked,
        ),
        Some(Commands::Daemon { action }) => {
            vaults::handle_daemon(cfg, cli.vault, cli.json, action).await
        }
        Some(Commands::Serve {
            bind,
            port,
            token,
            allow_keyless,
            allow_origin,
            allow_host,
            mcp_allow_write,
            mcp_max_output_chars,
        }) => {
            let vault = resolve_active_vault(&cfg, cli.vault.as_deref())?;
            let storage = Storage::open_default()?;
            let opts = serve::ServeOptions {
                token,
                allow_keyless,
                allow_origins: allow_origin,
                allow_hosts: allow_host,
                mcp: serve::McpHttpOptions {
                    allow_write: mcp_allow_write,
                    max_output_chars: mcp_max_output_chars,
                },
            };
            serve::run_http_server_with_options(cfg, vault, storage, &bind, port, opts).await
        }
        Some(Commands::Mcp {
            read_only,
            max_output_chars,
        }) => {
            let vault = match cli
                .vault
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(spec) => Some(resolve_active_vault(&cfg, Some(spec))?),
                None => resolve_active_vault(&cfg, None).ok(),
            };
            let storage = Storage::open_default()?;
            let server = McpServer::new_optional(cfg, vault, storage)
                .with_read_only(read_only)
                .with_max_output_chars(max_output_chars);
            server.run_stdio().await
        }
        Some(Commands::Alias { action }) => shell_alias::cmd_alias(action, cli.json),
        Some(Commands::Doctor) => vaults::handle_doctor(&cfg, cli.vault.as_deref(), cli.json),
        Some(Commands::Update { check, force }) => {
            vaults::handle_update(&cfg, cli.json, check, force).await
        }
    }
}
