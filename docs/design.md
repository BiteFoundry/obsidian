# `obsidian` Engineering Design

This document describes the architecture, verified runtime invariants, core design tradeoffs, explicit non-goals, security and privacy model, and terminal compatibility contract of `@bitefoundry/obsidian` (`BiteFoundry/obsidian`, binary `bitefoundry-obsidian`).

---

## 1. Architecture Overview

`bitefoundry-obsidian` compiles into a single native binary that reads and writes local Obsidian Markdown vaults directly on disk (auto-discovered from `obsidian.json` or registered in `config.toml`), maintains an incremental native filesystem watcher and bundled SQLite WAL + FTS5 + wikilink graph index, and exposes four user and agent interfaces from one shared core: interactive TUI, scriptable CLI, local Axum HTTP JSON API (`127.0.0.1:8792`), and stdio JSON-RPC 2.0 MCP server.

```mermaid
flowchart LR
    subgraph Vault["Local Markdown Vault (Source of Truth)"]
        MD["Markdown Notes (*.md)<br/>YAML Frontmatter, [[Wikilinks]],<br/>Callouts, Tasks, Embeds"]
        META["Vault Config & Media<br/>obsidian.json · .obsidian/daily-notes.json<br/>Attachments / HTML / .trash/"]
    end

    subgraph Core["Local Core (Single Native Binary)"]
        FS["Vault FS & Parser (src/vault/)<br/>safe_vault_path Jail · Atomic Writes<br/>Shortest-Path Wikilink & Alias Resolver"]
        WATCH["Native File Watcher & IPC Daemon<br/>(src/sync.rs, src/daemon.rs)<br/>notify (55ms debounce / 180ms coalesce)<br/>+ Polling Fallback"]
        DB[("SQLite WAL + FTS5 + Graph Index<br/>(src/storage/db/)<br/>trigram FTS5 + <3-char LIKE fallback<br/>notes, links, tags, headings, tasks")]
    end

    subgraph Surfaces["4-in-1 Interfaces"]
        TUI["Interactive TUI (src/tui.rs, src/ui/)<br/>Ratatui 0.30 + bitefoundry-tui-chrome<br/>3-Pane Canvas, Inline Editor & Braille Graph"]
        CLI["Scriptable CLI (src/cli/)<br/>--json / -p --print / --pager"]
        API["Local HTTP API (src/serve.rs)<br/>Axum 0.8 on 127.0.0.1:8792"]
        MCP["MCP Server (src/mcp.rs)<br/>stdio JSON-RPC 2.0 (21 tools)"]
    end

    MD <--> FS
    META <--> FS
    MD --> WATCH
    FS <--> DB
    WATCH --> DB
    DB <--> TUI
    DB <--> CLI
    DB <--> API
    DB <--> MCP
    WATCH --> TUI
    FS <--> TUI
    FS <--> CLI
    FS <--> API
    FS <--> MCP
```

---

## 2. Measured Footprint & Performance Characteristics

All claims below separate **code-verified invariants** (enforced in unit tests) from **reproducible local measurements** (no fabricated benchmark numbers).

### Verified Runtime & Rendering Invariants

- **Zero-wakeup idle loop (`0.0%` steady-state idle UI CPU when settled)**:
  - Terminal input is read on a dedicated OS-blocking `EventReader` (`bitefoundry_tui_chrome::EventReader`, `src/tui.rs`) instead of polling crossterm on a fixed timer.
  - `next_ui_deadline(_app, ui, now)` returns `None` whenever the workspace is settled (Note mode or settled Knowledge Graph, no pending inline-editor autosave debounce, no active toast expiry, and no `which-key` leader timeout), allowing `tokio::select!` to block indefinitely with 0 wakeups/sec until the next terminal or vault-watcher event. Verified by `tui::tests::next_ui_deadline_returns_none_when_idle_and_earliest_when_active`.
- **Conditional 33ms graph physics ONLY while animating**:
  - `GRAPH_PHYSICS_INTERVAL = Duration::from_millis(33)` is scheduled exclusively while `is_graph_animating(ui)` is true (`ui.canvas_mode == CanvasMode::Graph && ui.graph_sim.is_active()`).
  - Once physics settles (`SETTLE_FRAME_LIMIT = 45` or `energy == 0.0`) or the user switches back to Note mode, graph timers are immediately silenced and `next_ui_deadline` returns `None`. Verified in `tui::tests::next_ui_deadline_returns_none_when_idle_and_earliest_when_active`.
- **Dual-tier bounded `FxHashMap` note/block render cache + `SmallVec`**:
  - `CanvasLinesCache` (`src/ui/note_view/cache.rs`) caches assembled note canvases (`MAX_NOTE_CACHE_ENTRIES = 64`) and individual rendered blocks (`MAX_BLOCK_CACHE_ENTRIES = 2048`) in `FxHashMap` tables with LRU half-eviction (`evict_half_lru`), storing per-line interactive action pills inline in `SmallVec<[(u16, u16, ButtonId); 2]>`.
  - Hover, scroll, focus transitions, and block selection overlays (plus single-block `SelectedParagraphPatch` for focused top-level paragraphs) apply directly over the cached `Arc<[RenderedLine]>` without rebuilding cached blocks.
  - Verified by `ui::note_view::tests::incremental_canvas_cache_zero_invalidation_on_scroll_hover_selection_and_block_reuse`: hover, scroll, focus changes, and selection traversal across every block incur **0** note rebuilds and **0** block rebuilds (with cell-by-cell parity against direct rendering); mutating a single block (e.g., toggling one task checkbox) rebuilds **only that 1 modified block** and reuses all remaining sibling blocks from cache; and cache growth is strictly bounded by `MAX_BLOCK_CACHE_ENTRIES`.
- **Bounded frame pacing & allocation-free layout invalidation**:
  - `FramePacer` (`bitefoundry_tui_chrome::FramePacer`) paces redraws while draining input bursts under dual bounds (`BATCH_EVENT_CAP = 4096`, `BATCH_TIME_CAP = 16ms`) with scroll/resize/move coalescing (`coalesce_pushed_event`).
  - `LayoutSnapshot` is `Copy` (statically checked via `assert_copy::<LayoutSnapshot>()` in `tui::tests::layout_snapshot_is_copy_and_tracks_active_note_epoch`), so per-event layout invalidation checks perform zero heap allocations.
- **Event-driven incremental vault indexing (0 full scans while idle)**:
  - `src/sync.rs` uses native OS filesystem events (`notify::recommended_watcher` — `ReadDirectoryChangesW`, `FSEvents`, `inotify`) with bounded debouncing (`DEFAULT_DEBOUNCE_MS = 55`, `DEFAULT_MAX_COALESCE_MS = 180`, `MAX_PENDING_PATHS = 256`) and path-scoped `Storage::sync_paths` updates, skipping unchanged files via `(mtime_ms, mtime_ns, size_bytes)` and SHA-256 content hashes.
  - Concurrent HTTP API reads coalesce per-vault refreshes through `VaultSyncGate` (`src/serve.rs`) while sequential reads after disk writes always observe fresh state.

### Reproducible Local Measurement Commands

```sh
# 1. Verify zero-wakeup idle deadline, 33ms conditional graph physics, Copy LayoutSnapshot, and dual-tier FxHashMap cache invariants
cargo nextest run --all-targets -E 'test(next_ui_deadline) | test(layout_snapshot) | test(incremental_canvas_cache)'

# 2. Reproduce 0 vs 16,000-note scaling benchmark (3 warmup, 30 measured samples, English query `quill42z`)
cargo test --release --locked --test perf_scaling -- --ignored --nocapture

# 3. Measure stripped release binary size
cargo build --release --locked
ls -lh target/release/bitefoundry-obsidian   # or: (Get-Item target\release\bitefoundry-obsidian.exe).Length

# 4. Observe steady-state idle CPU & RSS of the TUI
# Launch `bitefoundry-obsidian`, wait for initial vault scan to settle (or settle Graph View),
# then inspect with `ps -o pid,%cpu,rss,comm` or `Get-Process bitefoundry-obsidian`.
```

### Measured `perf_scaling` Output (`v0.9.1`, `7e14608`)

- **Environment**: `AMD Ryzen 9 9950X`, `61.4 GiB RAM`, `Microsoft Windows NT 10.0.26300.0`, `rustc 1.99.1 (58cf8f9c3 2026-10-13)`
- **Command**: `cargo test --release --locked --test perf_scaling -- --ignored --nocapture` (`RUSTC_WRAPPER=""`)
- **Fixture**: 0 vs 16,000 initial notes (written in `5,804 ms`), 3 warmup runs, 30 measured samples, query `quill42z`
- **Local release binary (`bitefoundry-obsidian.exe`)**: `11,621,376` bytes (`11.1 MiB`)

```text
wrote 16000 notes in 5804 ms
this build: 0 notes / 16000 notes, ms
  MCP create_note, median                             8.95      6.16
  MCP list_notes(limit=1), median                     0.21      4.82
  GET /api/v1/search, median                          0.37      1.01
  mcp start to first answer, new index               53.60   2889.92
  mcp start to first answer, existing index          19.56    111.42
  serve start to first search, existing index        28.70    115.01
test requests_at_16k_notes_cost_about_what_they_cost_in_an_empty_vault ... ok
```

Related functional tests (not timed in `perf_scaling`): Korean/CJK substring search (`src/storage/db/tests.rs:379-402`) and `move_note` wikilink/Markdown link rewriting (`tests/vault_e2e/core_cli_mcp.rs:464`).

Qualitatively, `bitefoundry-obsidian` eliminates the Electron/Chromium/V8 runtime, CodeMirror/DOM layout engine, and multi-process webview overhead of the desktop Obsidian application by operating directly on local Markdown files, native Rust, Ratatui cell diffs, and bundled SQLite.

---

## 3. Core Design Tradeoffs

| Decision | Chosen Design | Alternative Rejected | Rationale |
| --- | --- | --- | --- |
| **Source of truth vs index** | Plain `.md` files on disk remain the sole source of truth; bundled SQLite WAL (`PRAGMA journal_mode = WAL`, `synchronous = NORMAL`, `mmap_size = 64 MiB`, `cache_size = -8000`, separate `PRAGMA query_only = ON` reader) is a disposable derived index (`src/storage/db/`) | Storing notes inside a proprietary database or keeping everything in RAM without SQLite | 100% interoperability with Obsidian Desktop, Git, and external editors; instant startup and offline FTS5/backlink/graph queries without re-scanning every note on every command. |
| **CJK & substring search** | SQLite FTS5 `trigram` tokenizer for ≥ 3-character tokens with automatic case-insensitive `LIKE` fallback for 1–2 character queries (`src/storage/db/search.rs`) | External search sidecar or `unicode61` whitespace-only tokenization | Single zero-dependency binary where Korean/CJK queries match inside compound words (`회의록` finds `주간회의록`) and short 1–2 character queries still return accurate hits. |
| **Dual-tier canvas render cache** | Bounded `CanvasLinesCache` (`64` notes + `2048` blocks in `FxHashMap` with LRU half-eviction) + `SmallVec` pills + zero-rebuild selection/scroll overlay (`src/ui/note_view/cache.rs`) | Re-parsing/re-wrapping the entire note on every scroll, hover, or keypress | Keeps long Markdown notes (tables, callouts, code blocks, inline embeds) snappy under rapid navigation and single-checkbox edits while bounding memory. |
| **Terminal knowledge graph** | Deterministic focal-centered force-directed + golden-angle Fermat spiral layout rendered onto Ratatui `Marker::Braille` canvas with Liang-Barsky viewport clipping (`src/ui/graph_view.rs`) and conditional 33ms physics | Always-on 60 FPS background physics tick or external GUI window | Smooth interactive zoom (`0.25x`..=`6.0x`), pan, and 1-hop drag inside any terminal while dropping back to `0.0%` idle CPU as soon as the graph settles. |
| **Compact-by-default agent reads** | `notes read --json`, `daily --json`, and MCP `read_note` return compact note payloads by default (plus explicit `--full` / `compact: false` and cursor-paginated `notes list` / `tasks`) | Always returning full parsed AST `blocks` (~10x raw size) and unbounded arrays | Minimizes LLM context-window bloat and latency for AI agents while preserving full metadata access on demand. |
| **Crash & binary size profile** | Release profile `panic = "abort"` + `opt-level = "s"` + `lto = "fat"` + `strip = "symbols"`, paired with `TerminalGuard` + `install_panic_hook` calling `restore_terminal_best_effort()` and Kitty graphics cleanup (`src/tui.rs`) | Unwinding panics (`panic = "unwind"`) with large unwind tables | Compact native binaries that still restore raw mode, alternate screen, mouse capture, and Kitty pixel layers cleanly on panic. |
| **Single action registry** | Static `OBSIDIAN_ACTIONS` (`ActionRegistry` in `src/ui/action/registry.rs`) feeds `?` Help (`build_help_lines`), `which-key` leader popups (`g`, `y`), scoped footer hints, and Quick Switcher `>` commands; verified against `README.md` by `tests/docs_sync.rs` | Separate hand-maintained keymaps, help text, and README tables | Prevents keybinding and documentation drift across UI surfaces and CI. |

---

## 4. Explicit Non-Goals

- **No Obsidian Desktop community plugin runtime**: `bitefoundry-obsidian` does not embed Chromium/V8 or execute third-party Obsidian JavaScript plugins (such as Dataview, Excalidraw, or custom DOM themes). Standard Markdown, YAML frontmatter, callouts, tables, math, footnotes, wikilinks, embeds, and `.obsidian/daily-notes.json` are supported natively.
- **No proprietary cloud sync backend**: Vaults are 100% local Markdown directories. Users who want cross-device sync can continue using Obsidian Sync, Git, Syncthing, iCloud, or OneDrive directly on the vault folder — the native file watcher automatically picks up external changes.
- **No silent background auto-updater**: `bitefoundry-obsidian` never replaces its own binary in the background; updates happen only when the user explicitly runs `bitefoundry-obsidian update` or upgrades via Homebrew, npm, or `cargo-binstall`.
- **No telemetry, analytics, or crash reporting**: Zero analytics SDKs, usage beacons, or remote crash uploads exist anywhere in the codebase.

---

## 5. Security & Privacy Model

- **100% local-first & zero telemetry**: Normal TUI, CLI, HTTP API, and MCP operation makes **zero** outbound network requests. The only optional outbound network call is checking/downloading a verified GitHub Release when the user explicitly invokes `bitefoundry-obsidian update`.
- **Vault path jail & symlink containment**:
  - `safe_vault_path` (`src/vault/fs/scan.rs`) normalizes and jails every relative path inside the active `vault_root`, rejecting `..` traversal, Windows drive prefixes and NTFS alternate data streams (`:`), non-normal path components, and paths escaping `vault_root`.
  - Symlink components pointing outside the vault are checked via `has_symlink_component_in_vault` before mutating or indexing files.
  - Both the HTTP API `vault=` query/body parameter and the MCP `vault` argument strictly accept only the launch vault and registered or auto-discovered vaults; arbitrary unregistered filesystem paths are rejected uniformly and never scanned.
- **Hardened local HTTP API (`bitefoundry-obsidian serve`, default `127.0.0.1:8792`)**:
  - Binds to loopback `127.0.0.1:8792` (`config::DEFAULT_SERVE_PORT`) by default. Non-loopback binds (`--bind 0.0.0.0`, etc.) refuse to start without `--token` (`--allow-keyless` is restricted strictly to loopback binds).
  - Every `/api/v1/*` route requires `Authorization: Bearer <token>` (`GET /health` is unauthenticated); when `--token` is omitted on loopback, a 32-byte random token is generated per run and printed once to `stderr`.
  - Enforces a `Host` header DNS-rebinding guard (`403 Host not allowed`, extendable via `--allow-host`) and strict browser `Origin` checks (`403 Origin not allowed`), sending no wildcard CORS headers (`--allow-origin` / `--cors-origin` matches exact origins only).
- **Destructive action friction & safe writes**:
  - Moving an active note to `.trash/` from the TUI (`X`) uses `ConfirmFriction::DestructiveUppercaseY` (`Shift+Y` or Korean `Shift+ㅛ`, ignoring `Enter` and lowercase `y`) with a structured blast-radius modal showing **Note**, **Path**, **Vault**, **Backlinks (`N incoming link(s)`)**, and **Action** (`src/ui/overlays/confirm.rs`, `src/ui/app/actions_notes.rs`).
  - MCP `delete_note` requires literal `"confirm": true` and moves files safely into `<vault>/.trash/`; CLI `notes delete` requires `--yes`.
  - All note writes use atomic temp-file replacement (`write_atomic`), and surgical checkbox toggles (`toggle_task_at_line_verified`) support conflict verification via `expected_text`, `expected_checked`, and `expected_mtime_ms` so external edits never corrupt neighboring lines.
  - Ambiguous short note titles or aliases fail with candidate paths rather than silently editing or moving the wrong file.
- **Supply-chain & CI hardening**:
  - Release binaries are compiled with `cargo auditable` to embed dependency SBOM metadata, attested with GitHub SLSA Build Provenance (`actions/attest-build-provenance`) plus `SHA256SUMS.txt`, and published to npm with `--provenance`.
  - Dependencies are audited via `cargo deny` (`deny.toml`) and pruned via `cargo machete`.
  - Every GitHub Action in `.github/workflows/` is pinned to a full 40-character commit SHA with minimal `permissions`, verified by `actionlint`, `pinact`, and `zizmor` (`persona: "pedantic"`).

---

## 6. Terminal Compatibility Contract

- **Theme resolution, OSC 11 detection & 4-tier color degradation**:
  - Resolution precedence (`src/ui/theme.rs`): `NO_COLOR` (non-empty) > `--theme <name>` > persisted `config.theme_name` > `ThemePreset::Auto` (auto-detecting color tier and OSC 11 terminal background luminance via `bitefoundry-theme` across 14 built-in themes including `default` Terminal Inherit plus drop-in `.toml` themes).
  - Degrades cleanly across **TrueColor (24-bit)** → **ANSI 256** → **ANSI 16** → **`NO_COLOR`**, overlaying Obsidian Violet `OBSIDIAN_BRAND` (`#7C3AED` light / `#A78BFA` dark) onto neutral presets while keeping full curated palettes verbatim.
- **Synchronized frames (DEC Mode 2026)**:
  - Every TUI frame wraps terminal writes in `SyncGuard::begin()` (`CSI ? 2026 h` … `CSI ? 2026 l`) in `src/tui.rs` to eliminate partial-frame tearing on supporting emulators while degrading harmlessly elsewhere.
- **Pure 7-bit ASCII icons & non-interactive ANSI print modes**:
  - `--no-nerd-fonts`, `BITEFOUNDRY_ASCII=1`, or `TERM=dumb` switches chrome icons and CLI rendering to pure 7-bit ASCII glyphs (`IconSet::is_ascii()`).
  - `notes read <note> -p` / `--print`, `daily -p` / `--print`, and `--pager` reuse the TUI renderer (`src/ui/note_view/print.rs`) to emit styled ANSI output outside alternate-screen raw mode, respecting `NO_COLOR=1`.
- **Inline terminal graphics**:
  - Probes and degrades cleanly across **Kitty Graphics** → **iTerm2 (`OSC 1337`)** → **Sixel (`DCS q`)** → **24-bit Half-Blocks (`▀`)**, using `PixelLayerTracker` and Ratatui 0.30's `CellDiffOption::AlwaysUpdate` (`mark_rects_always_update`) to erase stale pixel rectangles cleanly without full-screen flicker, and gating pixel overlays by Z-order (`pixel_graphics_allowed_for_overlays`) across inline canvas images, `ImagePreview`, and `HtmlPreview` modals.
- **Windows ConPTY & mouse reporting**:
  - `ChromeTerminalGuard` snapshots and restores the original Windows console mode (preventing QuickEdit corruption) before probing graphics capabilities or enabling mouse capture (`src/tui.rs`).
  - `is_actionable_key` filters duplicate `KeyEventKind::Release` events emitted by Windows ConPTY, and `printable_text_char` preserves AltGr symbol input.
  - VT SGR mouse reporting (`bitefoundry-tui-mouse`) delivers consistent hover, drag, wheel zoom/scroll, pane-divider resizing, and click hit-testing across Windows Terminal, ConPTY, xterm.js, and Unix terminals.
- **Korean 2-beolsik IME normalization**:
  - In non-text command modes, `which-key` leader chords (`g`, `y`), and destructive confirmation modals (`Shift+ㅛ` → `Shift+Y`), `normalize_ime_key` translates Hangul 2-beolsik jamo to their corresponding ASCII keystrokes (`src/ui/event.rs`, `src/ui/overlays/confirm.rs`), while text-input contexts (inline note editor, Quick Switcher, note forms, file picker) pass native Hangul through unmodified.
