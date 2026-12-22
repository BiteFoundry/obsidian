<div align="center">

# `@bitefoundry/obsidian`

**Search local Obsidian vaults, manage Markdown notes and tasks, and inspect backlinks from the terminal.**

[![npm version](https://img.shields.io/npm/v/%40bitefoundry%2Fobsidian?style=flat-square&color=7C3AED)](https://www.npmjs.com/package/@bitefoundry/obsidian)
[![platforms](https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux-24292F?style=flat-square)](https://github.com/BiteFoundry/obsidian/blob/master/docs/NPM.md)
[![Rust & Ratatui](https://img.shields.io/badge/built%20with-Rust%20%2B%20Ratatui-DEA584?style=flat-square&logo=rust)](https://github.com/BiteFoundry/obsidian/blob/master/Cargo.toml)
[![License: MIT](https://img.shields.io/badge/license-MIT-00875A?style=flat-square)](https://github.com/BiteFoundry/obsidian/blob/master/LICENSE)
[![BiteFoundry/obsidian MCP server](https://glama.ai/mcp/servers/BiteFoundry/obsidian/badges/score.svg)](https://glama.ai/mcp/servers/BiteFoundry/obsidian)

[BiteFoundry](https://bitefoundry.dev/#app-obsidian) · [Engineering Design](https://github.com/BiteFoundry/obsidian/blob/master/docs/design.md) · [Latest release notes](https://github.com/BiteFoundry/obsidian/releases/latest)

<br />

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://bitefoundry.dev/assets/demos/obsidian-dark.avif?v=20261221-4" type="image/avif">
  <source media="(prefers-color-scheme: light)" srcset="https://bitefoundry.dev/assets/demos/obsidian-light.avif?v=20261221-4" type="image/avif">
  <img alt="Obsidian TUI Demo" src="https://bitefoundry.dev/assets/demos/obsidian.gif?v=20261221-4">
</picture>

```sh
brew install bitefoundry/tap/obsidian   # or: npm i -g @bitefoundry/obsidian
bitefoundry-obsidian                    # auto-discovers local vaults
```

Renames/moves rewrite unambiguous `[[wikilinks]]` and Markdown links via `move_note`. On 16,000 initial notes (`v0.9.1`, `Windows`, `rustc 1.99.1`): **`1.01 ms`** HTTP search median, **`6.16 ms`** MCP `create_note`, **`4.82 ms`** MCP `list_notes(limit=1)`, **`111.42 ms`** MCP warm start — see [docs/design.md](https://github.com/BiteFoundry/obsidian/blob/master/docs/design.md) or run `cargo test --release --locked --test perf_scaling -- --ignored --nocapture`.

</div>

---

## Highlights

| Pillar | Capabilities |
| :--- | :--- |
| **Zero-Auth Native Vault Discovery** | Automatically discovers every local Obsidian vault from `%APPDATA%\obsidian\obsidian.json` (Windows), `~/Library/Application Support/obsidian/obsidian.json` (macOS), or `~/.config/obsidian/obsidian.json` (Linux) — 100% local-first Markdown files on disk, zero API keys or cloud auth required. |
| **Obsidian-Native 3-Pane TUI** | Signature Obsidian purple (`#a78bfa` / `#7c3aed`) Minimal-Chrome workspace (`bitefoundry-obsidian`): collapsible **5-Tab Left Sidebar (`[`)** (`1 Files · 2 Tags · 3 Bookmarks · 4 Outline · 5 Tasks`), **Live Note Canvas** with YAML Frontmatter pills, `#tag` chips, semantic Callout cards, interactive `- [ ]` checkboxes (`Space`/`x` updates the `.md` file atomically), clickable `[[wikilinks]]`, inline HD `![[image.png]]` previews (`v`), **Right Backlinks & Outgoing Inspector (`B`)**, **Quick Switcher (`Ctrl+O`)**, **Daily Notes (`D`)**, and a **Live-Preview Theme Picker (`Ctrl+T` / `T`)** across **14 built-in themes** (including Terminal Inherit `default`) plus drop-in custom `.toml` themes. |
| **Interactive Knowledge Graph (`g r`)** | Force-directed & radial **Braille Canvas Knowledge Graph** rendered right inside the terminal: purple focal edges, 1-hop / 2-hop / unresolved ghost nodes, Local vs Global scope (`l`), hop depth (`+/-`), node cycling (`j`/`k`/`Tab`), and `Enter` jump-to-note. |
| **SQLite WAL + FTS5 + 4-in-1 Agent Interface** | Incremental `mtime_ms` + `size_bytes` filesystem scanner powering SQLite WAL + FTS5 search (Korean/CJK queries also match inside longer words), background watcher IPC daemon (`bitefoundry-obsidian daemon`), scriptable `--json` CLI, local **HTTP JSON API** (`bitefoundry-obsidian serve`, `:8792`, with MCP at `POST /mcp`), and **stdio MCP server** (`bitefoundry-obsidian mcp`, **21 typed tools** with `confirm: true` `.trash/` safety guard). |

---

## Quick Start

```bash
# 1. Install the native binary (choose one — no Node.js required for brew/curl/PowerShell)
brew install bitefoundry/tap/obsidian                       # macOS & Linux (Homebrew)
curl -fsSL https://bitefoundry.dev/i | sh -s obsidian       # macOS & Linux (SHA256-verified)
npm i -g @bitefoundry/obsidian                              # Windows / macOS / Linux (npm)
# Windows PowerShell (no Node): & ([scriptblock]::Create((irm https://bitefoundry.dev/w))) obsidian

# 2. Launch directly — auto-discovers your existing local Obsidian vaults!
bitefoundry-obsidian

# Optional: install a short shell alias (`ob` -> `bitefoundry-obsidian`)
bitefoundry-obsidian alias install

# Or scaffold a starter local vault anywhere:
bitefoundry-obsidian init ~/Documents/SecondBrain
bitefoundry-obsidian vaults list
```

Docs & MCP guide: [bitefoundry.dev/obsidian](https://bitefoundry.dev/obsidian)

```sh
bitefoundry-obsidian notes read "Roadmap" --json
```

Read a local note with its modification time and omission counts. Use a vault-relative path if several notes share its name. For full detail, add `--full` in the CLI or pass `compact: false` to `read_note` in MCP.

---

### Upgrade from 0.1.x

Update shell scripts from `obsidian notes list` or `obs notes list` to `bitefoundry-obsidian notes list`. In MCP settings, change `"command": "obsidian"` or `"command": "obs"` to `"command": "bitefoundry-obsidian"` and keep `"args": ["mcp"]`.

For npm, run `npm install -g @bitefoundry/obsidian`. Use a separate prefix when another program supplies an old command in the existing npm prefix. For a source install, run `cargo install --git https://github.com/BiteFoundry/obsidian --locked`. For a standalone install, download the asset named `bitefoundry-obsidian` for your platform. [Shared npm prefix](https://github.com/BiteFoundry/obsidian/blob/master/docs/NPM.md#keep-shared-commands-in-an-existing-npm-prefix) · [Standalone updater transition](https://github.com/BiteFoundry/obsidian/blob/master/docs/NPM.md#standalone-updater-transition)

## Keybindings Cheat Sheet

Powered by a single action registry (`OBSIDIAN_ACTIONS`) that drives the `?` Help overlay, `which-key` leader popups (`g` Go · `y` Yank), scoped footer hints, and Command Palette:

| Key | Action | Context |
| :--- | :--- | :--- |
| `Ctrl+O / Ctrl+K / Ctrl+P` | **Quick Switcher** & Command Palette (fuzzy notes + `>commands`) | Global |
| `z` | **Toggle Pane Zoom** (`Esc` unzoom) | Global |
| `g s` / `g n` / `g r` / `g b` | `which-key` Go chords: Sidebar · Note canvas · **Knowledge Graph** · Backlinks | Global |
| `g g` / `G` | Jump to top · Jump to bottom | Global |
| `y m` / `y y` / `y p` / `y i` | `which-key` Yank chords: Markdown/code · quick copy · path/`[[wikilink]]` · title/ID | Global |
| `l / +/- / 0,r / [/]` | Toggle Local/Global scope · Zoom · Reset view · Hop depth (`Enter` opens node) | Graph View |
| `D` | Open or create **Today's Daily Note** (reads `.obsidian/daily-notes.json`) | Global |
| `[ / Ctrl+B` | Toggle collapsible Left Sidebar | Global |
| `1 2 3 4 5` | Switch Sidebar tabs: **Files · Tags · Bookmarks · Outline · Tasks** | Global |
| `B` | Toggle Right Inspector (**Linked Mentions / Backlinks** & Outgoing Links) | Global |
| `Tab / Shift+Tab` | Cycle focus across Sidebar, Canvas, and Inspector | Global |
| `J` / `K` / `Ctrl+D` / `Ctrl+U` | Scroll note preview 3 lines or half-page up/down without leaving Sidebar | Sidebar |
| `Space / x` | Toggle live `- [ ]` / `- [x]` checkbox surgically in the `.md` file | Canvas / Tasks |
| `Enter` / `Backspace / Alt+Left` | Follow `[[wikilink]]` / Navigate back in note history stack | Canvas |
| `a` / `n` / `b` / `w` | Quick Append · New Note · Toggle Bookmark · Toggle Centered/Full Page Width | Global |
| `e / i` / `Ctrl+E` | Edit inline in pane · Open in `$VISUAL` or `$EDITOR` and reindex on success | Note |
| `X` | Move active note to `.trash/` (requires `Shift+Y` confirmation with backlink blast-radius) | Global |
| `u` / `h` / `v / Alt+V` / `H` | Link Extractor · Toggle Inline Hrefs · HD Image Preview · Interactive HTML Preview | Global |
| `Ctrl+V` / `Ctrl+F` | Paste clipboard PNG into `Attachments/` · Attach local file (`z` zoxide jump) | Global |
| `Ctrl+T / T` | **Live-Preview Theme Picker** (14 built-in + custom `.toml` themes, `/` filter, `Esc` revert) | Global |
| `Ctrl+S` / `Ctrl+,` / `.` / `r` / `?` / `q / Ctrl+C` | Vault Switcher · Settings · Context Menu · Reindex Vault · Keybinding Help · Quit | Global |

### Themes & Customization

Press `Ctrl+T` or `T` inside the TUI to browse **14 built-in themes** with instant live preview (`default` Terminal Inherit, `midnight-dark`, `obsidian-dark`, `daylight-light`, `warm-paper`, `catppuccin-mocha`, `catppuccin-latte`, `tokyo-night`, `gruvbox-dark`, `gruvbox-light`, `nord`, `dracula`, `everforest-dark`, `rose-pine`), plus `ANSI 256/16` and `NO_COLOR`.

```bash
# Override theme or switch to pure 7-bit ASCII icons for a single session
bitefoundry-obsidian --theme tokyo-night
bitefoundry-obsidian --theme default --no-nerd-fonts
```

Drop custom `.toml` theme files into `~/.config/obsidian-cli/themes/*.toml` (or `~/.config/bitefoundry/themes/*.toml` to share across all BiteFoundry apps) — they appear automatically in the Theme Picker with a `[User]` badge.

**Desktop masthead typography** is opt-in: run `>Cycle desktop masthead typography` from the Command Palette (`Ctrl+P`) to switch `Off` → `Sans` → `Serif` (saved as `typography` in `config.toml`). With `Sans` or `Serif`, the note title stays pinned in a 2-row band above the scrolling body and, on Kitty, iTerm2 or Sixel terminals with a color theme, is drawn in a desktop font; other terminals show the native title in the same band. `Off` (the default) keeps the classic layout.

---

## CLI, HTTP API & MCP

### CLI (`--json` & `--vault` ready)

```bash
# Discover, register, scaffold & reindex local vaults
bitefoundry-obsidian vaults list --json
bitefoundry-obsidian vaults add ~/Vaults/Work --name work
bitefoundry-obsidian vaults add ~/Vaults/Archive --no-activate   # register without switching vaults
bitefoundry-obsidian vaults use work
bitefoundry-obsidian init ~/Vaults/Starter
bitefoundry-obsidian init --minimal ~/Vaults/Scratch            # just a Welcome note
bitefoundry-obsidian reindex

# Search, read (raw, styled ANSI `-p`/`--print`/`--pager`, or `--json`), author, daily notes & surgical checkbox toggles
bitefoundry-obsidian search "Architecture" --json
bitefoundry-obsidian notes list --folder Projects --json
bitefoundry-obsidian notes list --folder Projects --json --limit 50 --cursor "<next_cursor>"
bitefoundry-obsidian notes read "Q4 Architecture RFC"
bitefoundry-obsidian notes read "Q4 Architecture RFC" -p         # styled ANSI output (--print)
bitefoundry-obsidian notes read "Q4 Architecture RFC" --pager    # pipe rendered output through $PAGER
bitefoundry-obsidian notes read "Q4 Architecture RFC" --json
bitefoundry-obsidian notes read "Q4 Architecture RFC" --json --full
bitefoundry-obsidian notes create "Sprint Retro" --folder Notes --tags "retro,q4"
bitefoundry-obsidian notes create "Meeting Notes" --content-file notes.md   # --content - reads stdin
bitefoundry-obsidian notes append "Q4 Architecture RFC" "- [ ] Verify the release"
bitefoundry-obsidian notes append "Q4 Architecture RFC" --text-file changes.md
bitefoundry-obsidian notes replace "Q4 Architecture RFC" --find "Draft review" --replace "Review complete" --json
bitefoundry-obsidian notes move "Q4 Architecture RFC" "Archive/Q4 Architecture RFC" --json
bitefoundry-obsidian daily "--append=- [ ] Review PRs"
git log --oneline -5 | bitefoundry-obsidian daily --append-file -
bitefoundry-obsidian tasks --open --json   # paginated response (default 50; use --cursor or --all)
bitefoundry-obsidian toggle-task "Q4 Architecture RFC" 14

# Knowledge Graph & Link Intelligence
bitefoundry-obsidian backlinks "Q4 Architecture RFC" --json
bitefoundry-obsidian links "Q4 Architecture RFC" --json
bitefoundry-obsidian graph "Q4 Architecture RFC" --depth 2 --json
bitefoundry-obsidian orphans --json
bitefoundry-obsidian tags architecture --json

# Background watcher daemon, diagnostics & verified updates
bitefoundry-obsidian daemon start
bitefoundry-obsidian doctor --json
bitefoundry-obsidian update --check
```

`notes read` prints raw Markdown. With `--json`, it returns a compact object by default (`rel_path`, `title`, `raw_markdown`, `mtime_ms`, `omitted`, and `hint`); add `--full` to include `summary`, `parsed`, `backlinks`, `outgoing_links`, and `images` (`--compact` is kept as an alias for the default compact output). In `--full` output, `parsed` includes rendering `blocks` and body copies that can be around 10x the raw note size; select metadata with `jq` or use MCP `read_note` with `compact: false` when you do not need AST blocks. `daily --json` follows the same compact-by-default and `--full` rule, except that calls with a non-empty `--append` without `--full` return a minimal receipt (`rel_path`, `created`, `appended`). `notes list --json` and `tasks --json` return paginated objects with `returned`, `total`, `has_more`, `next_cursor`, and `notes`/`tasks` (default page size 50, max 500; pass `--cursor` to continue or `--all` for every item). `search --json` returns `query`, `limit` (clamped to `1..200`), `returned`, `has_more`, `next_cursor` (`null`), and `results`; when `has_more` is `true`, raise `--limit` up to 200 or narrow the query. Use `notes edit <NOTE>` for arbitrary body edits in your editor. `notes replace` edits a single literal match in the Markdown body and returns `replaced`, `matches`, and `rel_path`. When a `--json` command fails at runtime, stdout contains `{"ok":false,"error":{"code","message"}}` (with `candidates` on ambiguous note references), stderr is empty, and the exit code is 1; argument parsing errors print clap usage to stderr with exit code 2.

`--content-file`, `--text-file`, `--find-file`, `--replace-file`, and `daily --append-file` read text from a file, or from stdin with `-` (one leading BOM is dropped); `notes create --content -` reads stdin as well. A new note's file name has `_` in place of `#`, `[`, `]`, `^`, and characters file names cannot contain, so `notes create "C# Guide"` writes `C_ Guide.md` (a `#` would start a heading inside a `[[wikilink]]`). Existing files keep their names.

| v0.2.3 | Equivalent command |
| :--- | :--- |
| `notes list --json \| jq '.[]'` | `notes list --json --all \| jq '.notes[]'` |
| `tasks --open --json \| jq '.[]'` | `tasks --open --json --all \| jq '.tasks[]'` |
| `search Q --json \| jq '.[]'` | `search Q --json \| jq '.results[]'` |
| `notes read X --json \| jq '.summary'` | `notes read X --json --full \| jq '.summary'` |
| `daily --json \| jq '.note.summary'` | `daily --json --full \| jq '.note.summary'` |

### Local HTTP JSON API (`bitefoundry-obsidian serve`)

```bash
bitefoundry-obsidian serve --bind 127.0.0.1 --port 8792 --token "$API_TOKEN"
curl -H "Authorization: Bearer $API_TOKEN" "http://127.0.0.1:8792/api/v1/search?q=Architecture"
curl -H "Authorization: Bearer $API_TOKEN" "http://127.0.0.1:8792/api/v1/graph?note=Q4%20Architecture%20RFC&depth=2"
```

Without `--token`, `serve` prints a random token for the run on stderr (`--allow-keyless` turns this off on loopback). Requests from other websites and unknown `Host` names are rejected, a non-loopback `--bind` requires `--token`, and `vault=` accepts registered vaults only. Browser apps on another origin need `--allow-origin <origin>`.

`PUT /api/v1/notes/<path>` with `{"content": "...", "overwrite": true}` replaces a note after copying its previous content to `.trash/`. `POST /mcp` serves the MCP tools below over streamable HTTP with the same token. They are read-only unless `serve` runs with `--mcp-allow-write`; `--mcp-max-output-chars` sets the response budget.

See the [HTTP endpoint catalog](https://github.com/BiteFoundry/obsidian/blob/master/docs/API.md) and [OpenAPI schema](https://github.com/BiteFoundry/obsidian/blob/master/docs/openapi.yaml).

### MCP Server (`bitefoundry-obsidian mcp`)

```json
{
  "mcpServers": {
    "obsidian": {
      "command": "bitefoundry-obsidian",
      "args": ["mcp"]
    }
  }
}
```

Exposes 21 Obsidian tools: `list_vaults`, `search_notes`, `read_note`, `list_notes`, `create_note`, `append_note`, `update_frontmatter`, `delete_note`, `daily_note`, `get_backlinks`, `get_outgoing_links`, `get_local_graph`, `list_tags`, `find_by_tag`, `list_tasks`, `toggle_task`, `find_orphans`, `reindex_vault`, `move_note`, `replace_note_text`, `write_note`.

Add `--read-only` to the MCP server's `args` to expose only read tools and reject write and destructive calls. Add `--max-output-chars <N>` to set the response text budget (default 32,000 characters). JSON tool results include `structuredContent` alongside text. If the payload exceeds the budget, the server trims list items where possible or returns a text-only excerpt with an omission marker.

See the [MCP tool catalog and argument schemas](https://github.com/BiteFoundry/obsidian/blob/master/docs/MCP.md), [engineering design](https://github.com/BiteFoundry/obsidian/blob/master/docs/design.md), and [npm packaging details](https://github.com/BiteFoundry/obsidian/blob/master/docs/NPM.md).

`move_note` renames or moves a note within a vault, updates incoming wikilinks and Markdown links that need a new target, and rewrites relative Markdown links, images, and attachments inside the moved note so they keep pointing to the same files. Ambiguous note references return an error; pass a vault-relative path when multiple notes share a title or alias. Use `append_note` and `replace_note_text` for Markdown, `write_note` (`overwrite: true`; the previous content goes to `.trash/`) to replace a whole note, `toggle_task` for checkboxes, and `update_frontmatter` for YAML properties. [Editing surfaces and move examples](https://github.com/BiteFoundry/obsidian/blob/master/docs/MCP.md#read-and-edit-notes)

## Security & Privacy

Vault discovery, indexing, and note operations are entirely local and make zero cloud calls. The app sends no telemetry. Running `bitefoundry-obsidian update` explicitly contacts GitHub Releases.

| Platform | Config (`config.toml`) | SQLite index (`index.db`) |
| :--- | :--- | :--- |
| Windows | `%APPDATA%\obsidian-cli\config.toml` | `%LOCALAPPDATA%\obsidian-cli\index.db` |
| macOS | `~/Library/Application Support/obsidian-cli/config.toml` | `~/Library/Application Support/obsidian-cli/index.db` |
| Linux | `~/.config/obsidian-cli/config.toml` | `~/.local/share/obsidian-cli/index.db` |

Linux honors `XDG_CONFIG_HOME` and `XDG_DATA_HOME`. On any platform, `OBSIDIAN_CONFIG_DIR` and `OBSIDIAN_DATA_DIR` override the defaults. Run `bitefoundry-obsidian doctor --json` for the active paths.

To reset settings and the index, exit the app, stop its daemon, and shut down any HTTP or MCP server. Remove `config.toml`, `index.db`, and any `index.db-wal` or `index.db-shm` files next to the index. This clears app settings and indexed data, including bookmarks. Run the commands for your platform with the paths reported by `doctor` if you have set overrides.

```powershell
$index = "$env:LOCALAPPDATA\obsidian-cli\index.db"
"$env:APPDATA\obsidian-cli\config.toml", $index, "${index}-wal", "${index}-shm" |
  Where-Object { Test-Path -LiteralPath $_ } |
  ForEach-Object { Remove-Item -LiteralPath $_ }
```

```sh
# macOS
app_dir="$HOME/Library/Application Support/obsidian-cli"
rm -f "$app_dir/config.toml" "$app_dir/index.db" "$app_dir/index.db-wal" "$app_dir/index.db-shm"

# Linux
config_dir="${XDG_CONFIG_HOME:-$HOME/.config}/obsidian-cli"
data_dir="${XDG_DATA_HOME:-$HOME/.local/share}/obsidian-cli"
rm -f "$config_dir/config.toml" "$data_dir/index.db" "$data_dir/index.db-wal" "$data_dir/index.db-shm"
```

### Verifying Release Binaries

Download the asset and its matching `SHA256SUMS.txt` from the same GitHub Release. Current releases provide GitHub build-provenance attestations for the archives (`.tar.gz` and `.zip`), the standalone Windows x64 executable `bitefoundry-obsidian.exe`, and `SHA256SUMS.txt`. npm packages publish with `--provenance`.

```sh
# For an archive, replace bitefoundry-obsidian.exe with the downloaded archive filename.
gh attestation verify bitefoundry-obsidian.exe --repo BiteFoundry/obsidian
gh attestation verify SHA256SUMS.txt --repo BiteFoundry/obsidian

# Run in the download directory and confirm the asset filename prints OK.
sha256sum -c SHA256SUMS.txt --ignore-missing
```

The Windows executable ships without an Authenticode signature. Verify it before running.

---

## `@bitefoundry` Enterprise Terminal Suite

| Package | Commands | Workspace | Interfaces |
| :--- | :--- | :--- | :--- |
| [`@bitefoundry/teams`](https://github.com/BiteFoundry/teams) | `teams` | Microsoft Teams (Chats, Channels, Meetings & Threads) | TUI · CLI · HTTP · MCP |
| [`@bitefoundry/outlook`](https://github.com/BiteFoundry/outlook) | `outlook` | Microsoft Outlook (Mail, Calendar & Contacts) | TUI · CLI · HTTP · MCP |
| [`@bitefoundry/onenote`](https://github.com/BiteFoundry/onenote) | `onenote` | Microsoft OneNote (Notebooks, Sections & Pages) | TUI · CLI · HTTP · MCP |
| [`@bitefoundry/sharepoint`](https://github.com/BiteFoundry/sharepoint) | `sharepoint`, `bitefoundry-onedrive` | Microsoft SharePoint & OneDrive (Sites, Libraries & Lists) | TUI · CLI · HTTP · MCP |
| [`@bitefoundry/atlassian`](https://github.com/BiteFoundry/atlassian) | `atlassian`, `confluence`, `conf` | Atlassian Jira (Kanban, Sprints, JQL) & Confluence Wiki | TUI · CLI · HTTP · MCP |
| [`@bitefoundry/notion`](https://github.com/BiteFoundry/notion) | `notion` | Notion (Editorial Pages, Interactive Blocks & Databases) | TUI · CLI · HTTP · MCP |
| [`@bitefoundry/gdocs`](https://github.com/BiteFoundry/google) | `gdocs` | Google Docs & Drive (Documents, Shared Files & Comments) | TUI · CLI · HTTP · MCP |
| [`@bitefoundry/linear`](https://github.com/BiteFoundry/linear) | `linear` | Linear (Issues, Cycles, Projects & Triage) | TUI · CLI · HTTP · MCP |
| **`@bitefoundry/obsidian`** *(this repo)* | `bitefoundry-obsidian` | Obsidian (Local Vaults, Backlinks & Interactive Knowledge Graph) | TUI · CLI · HTTP · MCP |

---

> **Disclaimer:** Unofficial terminal client for Obsidian vaults. Not affiliated with, endorsed by, or sponsored by Dynalist Inc. (Obsidian).
