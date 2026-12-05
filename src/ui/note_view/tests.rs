use std::sync::Arc;

use tokio::sync::{mpsc, watch};
use unicode_width::UnicodeWidthStr;

use super::{
    cache::{BlockRenderKey, RenderedLine, MAX_BLOCK_CACHE_ENTRIES},
    layout::build_canvas_lines,
    *,
};
use crate::{
    config::AppConfig,
    models::{CalloutKind, InlineSpan, NoteBlock, NoteDetail, NoteSummary},
    storage::Storage,
    sync::{FocusTarget, SyncCommand, SyncController},
    vault::{fs::toggle_task_at_line_verified, parser::parse_markdown, vault_from_dir},
};
fn render_note_lines(md: &str, title: &str, width: usize) -> (NoteDetail, Vec<RenderedLine>) {
    render_note_lines_themed(md, title, width, None)
}

fn render_note_lines_themed(
    md: &str,
    title: &str,
    width: usize,
    theme: Option<&crate::ui::theme::Theme>,
) -> (NoteDetail, Vec<RenderedLine>) {
    let tmp = tempfile::tempdir().unwrap();
    let vault = vault_from_dir(tmp.path(), Some("CanvasTestVault"));
    let cfg = AppConfig::default();
    let storage = Storage::open_in_memory().unwrap();
    let (focus_tx, _focus_rx) = watch::channel(FocusTarget::default());
    let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel::<SyncCommand>();
    let sync_ctrl = SyncController::from_channels(focus_tx, cmd_tx);
    let app = AppState::new(cfg.clone(), vault, storage, sync_ctrl);
    let ui = UiState::from_config(&cfg);

    let parsed = parse_markdown("Test.md", title, md);
    let detail = NoteDetail {
        summary: NoteSummary {
            rel_path: "Test.md".into(),
            title: title.into(),
            frontmatter: parsed.frontmatter.clone(),
            ..Default::default()
        },
        raw_markdown: md.to_string(),
        parsed,
        backlinks: Vec::new(),
        outgoing_links: Vec::new(),
        images: Vec::new(),
    };
    let theme = theme.unwrap_or(&ui.theme);
    let rendered = build_canvas_lines(&detail, &app, &ui, theme, width, 0, true);
    (detail, rendered)
}

fn lines_to_text(rendered: &[RenderedLine]) -> String {
    rendered
        .iter()
        .map(|rl| {
            rl.line
                .spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn nested_yaml_frontmatter_object_renders_a_property_pill() {
    let md = "---\ntracking:\n  owner: Mira\n  progress:\n    finished: true\n  sessions: 3\n---\n\nBody";
    let (_, rendered) = render_note_lines(md, "Properties", 80);
    let text = lines_to_text(&rendered);
    assert!(text.contains("tracking: owner: Mira, progress: {\"finished\":true}, sessions: 3"));
}

#[test]
fn embedded_html_does_not_fall_through_raw_tags() {
    let md = "# Embedded HTML Test\n\n<div><style>.x{color:red}</style><svg><desc>secret</desc><rect width=\"10\" height=\"10\"/></svg><p>Hello</p></div>\n";
    let (detail, rendered) = render_note_lines(md, "Embedded HTML Test", 80);
    let full_text = lines_to_text(&rendered);

    assert!(
        detail
            .parsed
            .blocks
            .iter()
            .any(|b| matches!(b, NoteBlock::HtmlEmbed { .. })),
        "expected NoteBlock::HtmlEmbed block, got: {:?}",
        detail.parsed.blocks
    );
    assert!(
        full_text.contains("[H: HTML]"),
        "expected [H: HTML] badge in:\n{full_text}"
    );
    assert!(
        full_text.contains("◈ Embedded HTML"),
        "expected Embedded HTML banner in:\n{full_text}"
    );
    assert!(
        full_text.contains("Hello"),
        "expected sanitized paragraph text 'Hello' in:\n{full_text}"
    );
    for forbidden in [
        "<div",
        "<style",
        ".x{color:red}",
        "color:red",
        "<svg",
        "<desc>",
        "secret",
        "<rect",
        "<p>",
        "</div>",
    ] {
        assert!(
            !full_text.contains(forbidden),
            "raw HTML/CSS/SVG leak detected ({forbidden}) in:\n{full_text}"
        );
    }
}

#[test]
fn table_cells_and_inline_syntax_no_raw_leakage() {
    let md = concat!(
            "---\n",
            "status: active\n",
            "---\n\n",
            "# Track C Spec\n\n",
            "| Item | Description |\n",
            "| :--- | ---: |\n",
            "| **Bold** [[Note|Alias]] `code` | 한글 셀 |\n\n",
            "Inline: _italic_, __bold__, ***both***, \\*esc\\*, $x^2$, ref[^1], <u>under</u>, and %%secret%% hidden.\n\n",
            "%%\nmultiline hidden secret\n%%\n\n",
            "> [!note]\n",
            "> Outer callout\n",
            ">> [!tip]\n",
            ">> Nested tip\n\n",
            "- [ ] Verify exact line_no toggle\n\n",
            "[^1]: Footnote detail body.\n",
        );

    let width = 64;
    let (detail, rendered) = render_note_lines(md, "Track C Spec", width);
    let full_text = lines_to_text(&rendered);

    // 1. Wikilinks index preserved from table cell `[[Note|Alias]]`
    assert!(
        detail
            .parsed
            .wikilinks
            .iter()
            .any(|w| w.target_raw == "Note" && w.alias.as_deref() == Some("Alias")),
        "expected wikilink [[Note|Alias]] in index, got: {:?}",
        detail.parsed.wikilinks
    );

    // 2. Table cells hold parsed `Vec<InlineSpan>` (no raw `**` / `[[`)
    let table = detail
        .parsed
        .blocks
        .iter()
        .find(|b| matches!(b, NoteBlock::Table { .. }))
        .expect("expected NoteBlock::Table");
    if let NoteBlock::Table { rows, .. } = table {
        let cell0 = &rows[0][0];
        assert!(
            cell0
                .iter()
                .any(|s| matches!(s, InlineSpan::Bold { text } if text == "Bold")),
            "expected Bold span in table cell, got: {cell0:?}"
        );
        assert!(
                cell0
                    .iter()
                    .any(|s| matches!(s, InlineSpan::Wikilink { target, alias, .. } if target == "Note" && alias.as_deref() == Some("Alias"))),
                "expected Wikilink span in table cell, got: {cell0:?}"
            );
        assert!(
            cell0
                .iter()
                .any(|s| matches!(s, InlineSpan::Code { text } if text == "code")),
            "expected Code span in table cell, got: {cell0:?}"
        );
    }

    // 3. Nested Callout (`> [!note]\n>> [!tip]`) parsed into nested AST
    let outer_callout = detail
        .parsed
        .blocks
        .iter()
        .find(|b| {
            matches!(
                b,
                NoteBlock::Callout {
                    callout_kind: CalloutKind::Note,
                    ..
                }
            )
        })
        .expect("expected outer Note callout");
    if let NoteBlock::Callout { body_blocks, .. } = outer_callout {
        assert!(
            body_blocks.iter().any(|b| matches!(
                b,
                NoteBlock::Callout {
                    callout_kind: CalloutKind::Tip,
                    ..
                }
            )),
            "expected nested Tip callout inside Note callout, got: {body_blocks:?}"
        );
    }

    // 4. Zero raw Markdown syntax or comment leakage in rendered canvas
    for forbidden in [
        "**",
        "[[",
        "%%secret%%",
        "secret",
        "multiline hidden",
        "_italic_",
        "__bold__",
        "***both***",
        "\\*esc\\*",
        "$x^2$",
        "<u>",
        "</u>",
        "ref[^1]",
    ] {
        assert!(
            !full_text.contains(forbidden),
            "unexpected raw syntax/comment leak ({forbidden}) in:\n{full_text}"
        );
    }

    // 5. Expected rendered content present
    for expected in [
        "Bold",
        "Alias",
        "code",
        "한글 셀",
        "italic",
        "bold",
        "both",
        "*esc*",
        "x^2",
        "under",
        "NOTE",
        "TIP",
        "Nested tip",
        "Footnote detail body.",
    ] {
        assert!(
            full_text.contains(expected),
            "missing expected rendered text ({expected}) in:\n{full_text}"
        );
    }

    // 6. CJK table rows stay strictly aligned within viewport width
    for rl in &rendered {
        let line_str: String = rl.line.spans.iter().map(|s| s.content.as_ref()).collect();
        if line_str.starts_with('┌')
            || line_str.starts_with('│')
            || line_str.starts_with('├')
            || line_str.starts_with('└')
        {
            let lw = UnicodeWidthStr::width(line_str.as_str());
            assert!(
                lw <= width,
                "table line exceeded width {width} (got {lw}): {line_str}"
            );
        }
    }

    // 7. Exact 1-based `line_no` survives frontmatter + multiline `%%comment%%` + nested callouts
    let task = detail
        .parsed
        .tasks
        .iter()
        .find(|t| t.text.contains("Verify exact line_no toggle"))
        .expect("expected task entry");
    let tmp = tempfile::tempdir().unwrap();
    let note_file = tmp.path().join("TrackC.md");
    std::fs::write(&note_file, md).unwrap();
    let now_checked =
        toggle_task_at_line_verified(&note_file, task.line_no, Some(&task.text), Some(false))
            .expect("toggle_task_at_line_verified must succeed with exact 1-based line_no");
    assert!(now_checked);
    let updated = std::fs::read_to_string(&note_file).unwrap();
    assert!(updated.contains("- [x] Verify exact line_no toggle"));
}

fn is_box_table_line(l: &str) -> bool {
    let t = l.trim();
    (t.starts_with('┌') && t.ends_with('┐'))
        || (t.starts_with('│') && t.ends_with('│'))
        || (t.starts_with('├') && t.ends_with('┤'))
        || (t.starts_with('└') && t.ends_with('┘'))
}

fn normalize_non_table_text(lines: &[String]) -> String {
    lines
        .iter()
        .filter(|l| !is_box_table_line(l))
        .map(|l| {
            l.replace("[w Wide]", "[w Mode]")
                .replace("[w Center]", "[w Mode]")
        })
        .collect::<String>()
        .chars()
        .filter(|ch| {
            !ch.is_whitespace()
                && !matches!(
                    ch,
                    '┃' | '│'
                        | '▎'
                        | '┌'
                        | '┬'
                        | '┐'
                        | '├'
                        | '┼'
                        | '┤'
                        | '└'
                        | '┴'
                        | '┘'
                        | '╭'
                        | '╰'
                        | '─'
                )
        })
        .collect()
}

fn extract_table_columns(lines: &[String]) -> (Vec<String>, Vec<Vec<usize>>) {
    let mut cols: Vec<String> = Vec::new();
    let mut border_cols_per_row: Vec<Vec<usize>> = Vec::new();

    for line in lines {
        let trimmed = line.trim();
        if !is_box_table_line(trimmed) {
            continue;
        }
        let mut col_pos = 0usize;
        let mut positions = Vec::new();
        for ch in trimmed.chars() {
            if matches!(
                ch,
                '┌' | '┬' | '┐' | '├' | '┼' | '┤' | '└' | '┴' | '┘' | '│'
            ) {
                positions.push(col_pos);
            }
            col_pos += unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        }
        border_cols_per_row.push(positions);

        if trimmed.starts_with('│') {
            let inner = trimmed
                .strip_prefix('│')
                .and_then(|s| s.strip_suffix('│'))
                .unwrap_or(trimmed);
            for (c_idx, cell) in inner.split('│').enumerate() {
                if cols.len() <= c_idx {
                    cols.resize(c_idx + 1, String::new());
                }
                for ch in cell.chars() {
                    if !ch.is_whitespace() {
                        cols[c_idx].push(ch);
                    }
                }
            }
        }
    }
    (cols, border_cols_per_row)
}

fn render_full_canvas_via_test_backend(
    app: &AppState,
    ui: &mut UiState,
    mode: PageWidthMode,
    total_visual_lines: usize,
) -> (Vec<String>, usize) {
    use ratatui::{backend::TestBackend, Terminal};

    ui.page_width = mode;
    ui.canvas_follow_selected = false;
    let term_w = 160u16;
    let term_h = 40u16;
    let content_x = match mode {
        PageWidthMode::Centered => (term_w - 86) / 2,
        PageWidthMode::Full => 1,
    };
    let content_w = match mode {
        PageWidthMode::Centered => 86u16,
        PageWidthMode::Full => term_w - 2,
    };

    let mut collected: Vec<String> = Vec::new();
    let mut offset = 0usize;
    let page_h = term_h as usize;

    while offset < total_visual_lines {
        let remaining = total_visual_lines - offset;
        let take = remaining.min(page_h);
        // `draw()` clamps `scroll` to `total_lines.saturating_sub(visible)`, so when the
        // final page is shorter than `page_h`, read only the trailing `take` rows.
        let max_scroll = total_visual_lines.saturating_sub(page_h);
        let actual_scroll = offset.min(max_scroll);
        let row_start = offset - actual_scroll;

        ui.canvas_scroll = offset;
        let backend = TestBackend::new(term_w, term_h);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut hitmap = HitMap::new();
        terminal
            .draw(|f| {
                let area = f.area();
                draw(f, area, app, ui, &mut hitmap);
            })
            .unwrap();

        let buf = terminal.backend().buffer();
        for y in row_start..(row_start + take) {
            let y_u16 = y as u16;
            // Margins outside `content_area` must remain completely blank (0 overflow).
            for x in 0..content_x {
                assert_eq!(
                    buf[(x, y_u16)].symbol(),
                    " ",
                    "left margin overflow at ({x},{y_u16}) in {mode:?}"
                );
            }
            for x in (content_x + content_w)..term_w {
                assert_eq!(
                    buf[(x, y_u16)].symbol(),
                    " ",
                    "right margin overflow at ({x},{y_u16}) in {mode:?}"
                );
            }
            let mut row_str = String::new();
            let mut x = content_x;
            while x < content_x + content_w {
                let sym = buf[(x, y_u16)].symbol();
                let w = UnicodeWidthStr::width(sym).max(1) as u16;
                row_str.push_str(sym);
                x += w;
            }
            collected.push(row_str.trim_end().to_string());
        }
        offset += take;
    }
    (collected, content_w as usize)
}

#[test]
fn test_centered_and_full_width_modes_lossless_parity() {
    use ratatui::{backend::TestBackend, Terminal};

    let md = concat!(
            "---\n",
            "status: active\n",
            "owner: 플랫폼아키텍처팀\n",
            "quarter: 2026-Q4\n",
            "priority: critical\n",
            "reviewer: 김철수\n",
            "tags: [architecture, rust, obsidian, korean-wrap, layout, terminal-ui, parity-test, unicode-width]\n",
            "---\n\n",
            "# 트랙D 무손실 텍스트 래핑 동등성 테스트 문서 제목이 매우 길어서 여든여섯 컬럼을 초과합니다\n\n",
            "## 한국어 헤딩이 여든여섯 컬럼을 훨씬 초과하더라도 행잉 인덴트와 함께 무손실로 줄바꿈되어야 합니다\n\n",
            "- [ ] 태스크 항목의 체크박스 히트 영역은 첫 번째 줄에 유지되면서 아주 긴 한국어 설명 문장은 다음 줄로 깔끔하게 정렬되어 손실 없이 표시되어야 합니다\n\n",
            "> 인용문 블록 내부에서도 한국어 장문 텍스트가 여든여섯 컬럼 제한을 넘어가면 연속 줄마다 왼쪽 세로 막대 접두사가 유지되면서 단 한 글자도 사라지지 않아야 합니다.\n\n",
            "> [!tip] 콜아웃 헤더 제목도 매우 길게 작성되어 여든여섯 컬럼을 넘어갈 때 세로 막대와 카드 배경을 유지하며 줄바꿈됩니다\n",
            "> 바깥쪽 콜아웃 본문 역시 아주 긴 한국어 문장으로 작성되어 중앙 정렬 모드와 전체 폭 모드에서 동일한 텍스트를 무손실로 보여줍니다.\n",
            ">> [!note] 중첩 콜아웃 헤더도 길게 작성하여 여든여섯 컬럼 이상에서 안전하게 줄바꿈되는지 검증합니다\n",
            ">> 중첩된 콜아웃 본문도 손실 없이 안전하게 래핑됩니다.\n\n",
            "![[한국어_임베드_대상_노트_제목이_매우_길어서_여든여섯_컬럼을_초과하는_경우의_테스트_문서#세부섹션헤더]]\n\n",
            "![[architecture_diagram_2026_final_very_long_filename_아키텍처설계도.png|아주 긴 이미지 대체 텍스트 설명이 잘리지 않고 래핑됩니다]]\n\n",
            "공백없이연속으로이어지는매우긴한국어문자열테스트가여든여섯컬럼을초과할때도단한글자도유실되지않고안전하게분할되어야합니다 ",
            "https://example.com/very/long/path/without/any/spaces/for/lossless/wrapping/verification/2026/track-d ",
            "[[아주긴위키링크대상문서이름공백없이이어짐|표시별칭도매우긴한국어공백없는문자열테스트]]\n\n",
            "| 항목 | 담당 팀 | 설명 및 비고 | 상태 |\n",
            "| :--- | :---: | :--- | ---: |\n",
            "| 텍스트 래핑 | 플랫폼팀 | 한글과 English가 섞인 긴 셀 설명 텍스트가 여러 줄로 감깁니다 | 완료 |\n",
            "| 폭 모드 동등성 | 코어팀 | Centered 86 컬럼과 Full 폭 모드에서 단 한 글자도 사라지지 않음 | 검증중 |\n\n",
            "```rust\n",
            "\tfn verify_lossless_code_block_wrapping_with_tabs_and_long_identifier(viewport_width: usize, expected_token: &str) -> bool { viewport_width >= 10 && !expected_token.is_empty() }\n",
            "```\n",
        );

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(root.join("ParityNote.md"), md).unwrap();
    std::fs::write(
        root.join("Backlinker.md"),
        "# Backlinker\n\nLinks to [[ParityNote]]!\n",
    )
    .unwrap();

    let vault = vault_from_dir(root, Some("ParityVault"));
    let mut cfg = AppConfig::default();
    cfg.upsert_vault(vault.clone(), true);
    let storage = Storage::open_in_memory().unwrap();
    storage.sync_vault(&vault).unwrap();

    let (focus_tx, _focus_rx) = watch::channel(FocusTarget::default());
    let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel::<SyncCommand>();
    let sync_ctrl = SyncController::from_channels(focus_tx, cmd_tx);
    let mut app = AppState::new(cfg.clone(), vault.clone(), storage, sync_ctrl);
    let mut ui = UiState::from_config(&cfg);
    app.reload_from_storage(&mut ui);
    app.open_note(&mut ui, "ParityNote.md", false);

    let detail = app.active_note.as_ref().expect("ParityNote loaded");
    assert!(detail.summary.frontmatter.len() >= 5);
    assert_eq!(detail.summary.tags.len(), 8);

    // 1. Direct width invariants across narrow, centered (86), and full (158) widths.
    for &w in &[26usize, 48, 86, 158] {
        ui.page_width = if w == 86 {
            PageWidthMode::Centered
        } else {
            PageWidthMode::Full
        };
        let rendered = build_canvas_lines(detail, &app, &ui, &ui.theme, w, 0, true);
        for (idx, rl) in rendered.iter().enumerate() {
            let lw = rl.line.width();
            assert!(
                lw <= w,
                "canvas line {idx} exceeded width {w} (got {lw}): {:?}",
                rl.line
            );
            for &(x_off, pw, _btn) in &rl.action_pills {
                assert!(
                    (x_off as usize) + (pw as usize) <= w,
                    "action pill exceeded width {w} on line {idx}: x={x_off}, w={pw}"
                );
            }
        }
        // All 8 quick action pills (no `[H: HTML]`: this note has no HTML) must survive via
        // multi-line flow wrap even at narrow width.
        let total_pills: usize = rendered.iter().map(|rl| rl.action_pills.len()).sum();
        assert_eq!(
            total_pills, 8,
            "expected all 8 quick action pills preserved at width {w}, got {total_pills}"
        );
    }

    // Verify structural continuation prefixes and hits at Centered (86) width.
    ui.page_width = PageWidthMode::Centered;
    let centered_rendered = build_canvas_lines(detail, &app, &ui, &ui.theme, 86, 0, true);
    let centered_text = lines_to_text(&centered_rendered);
    assert!(
        centered_rendered.iter().any(|rl| {
            let s: String = rl.line.spans.iter().map(|sp| sp.content.as_ref()).collect();
            s.starts_with("줄바꿈되어야")
        }),
        "expected wrapped Heading continuation aligned with the prefix-free heading in:\n{centered_text}"
    );
    let task_lines: Vec<&RenderedLine> = centered_rendered
        .iter()
        .filter(|rl| {
            let s: String = rl.line.spans.iter().map(|sp| sp.content.as_ref()).collect();
            s.contains("태스크 항목") || s.contains("표시되어야 합니다")
        })
        .collect();
    assert!(
        task_lines.len() >= 2,
        "expected wrapped Task to span >= 2 lines at width 86"
    );
    assert!(
        task_lines[0].task_checkbox.is_some(),
        "task_checkbox hit must stay on first wrapped Task row"
    );
    assert!(
        task_lines[1].task_checkbox.is_none(),
        "task_checkbox hit must not duplicate onto continuation rows"
    );
    let callout_cont_lines: Vec<&RenderedLine> = centered_rendered
        .iter()
        .filter(|rl| {
            let s: String = rl.line.spans.iter().map(|sp| sp.content.as_ref()).collect();
            s.starts_with("┃ ") && rl.bg_override == Some(ui.theme.bg_card)
        })
        .collect();
    assert!(
        callout_cont_lines.len() >= 6,
        "expected wrapped Callout header + body + nested callout lines with ┃ prefix & card_bg"
    );
    assert!(
        centered_text.contains("│     fn")
            && centered_text.contains("verify_lossless_code_block_wrapping"),
        "expected \\t -> 4-space expansion in CodeBlock:\n{centered_text}"
    );
    assert!(
        centered_text.contains("!expected_token.is_empty() }"),
        "expected 120-char CodeBlock tail preserved without truncation:\n{centered_text}"
    );

    ui.page_width = PageWidthMode::Full;
    let full_rendered = build_canvas_lines(detail, &app, &ui, &ui.theme, 158, 0, true);

    // 2. TestBackend::new(160, 40) Centered (86) <-> Full (158) lossless parity check.
    let (centered_buf_lines, _) = render_full_canvas_via_test_backend(
        &app,
        &mut ui,
        PageWidthMode::Centered,
        centered_rendered.len(),
    );
    let (full_buf_lines, _) = render_full_canvas_via_test_backend(
        &app,
        &mut ui,
        PageWidthMode::Full,
        full_rendered.len(),
    );

    let norm_centered = normalize_non_table_text(&centered_buf_lines);
    let norm_full = normalize_non_table_text(&full_buf_lines);
    assert_eq!(
        norm_centered, norm_full,
        "Centered(86) and Full(158) non-table normalized content must match losslessly"
    );

    // Table column-by-column lossless parity + exact `│` vertical border alignment.
    let (c_cols, c_borders) = extract_table_columns(&centered_buf_lines);
    let (f_cols, f_borders) = extract_table_columns(&full_buf_lines);
    assert_eq!(c_cols.len(), 4, "expected 4 table columns in centered mode");
    assert_eq!(
        c_cols, f_cols,
        "Centered(86) and Full(158) table column content must match losslessly"
    );
    assert!(
        c_borders.len() >= 5 && f_borders.len() >= 5,
        "expected box table border rows"
    );
    for (mode_name, borders) in [("centered", &c_borders), ("full", &f_borders)] {
        let expected_pos = &borders[0];
        assert_eq!(
            expected_pos.len(),
            5,
            "{mode_name}: 4-col box table must have 5 vertical border columns"
        );
        for (r_idx, row_pos) in borders.iter().enumerate() {
            assert_eq!(
                    row_pos, expected_pos,
                    "{mode_name}: table row {r_idx} vertical border columns misaligned: {row_pos:?} vs {expected_pos:?}"
                );
        }
    }

    // Spot-check critical tokens present in both modes.
    let joined_centered = centered_buf_lines.join("\n");
    for must_have in [
        "플랫폼아키텍처팀",
        "김철수",
        "#unicode-width",
        "#parity-test",
        "줄바꿈되어야",
        "표시되어야",
        "중첩된",
        "세부섹션헤더",
        "verify_lossless_code_block_wrapping",
        "expected_token.is_empty()",
        "track-d",
        "표시별칭도매우긴한국어",
    ] {
        let needle: String = must_have.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(
            norm_centered.contains(&needle),
            "missing expected token `{must_have}` in Centered(86) output:\n{joined_centered}"
        );
    }

    // 3. Inspector 25-col 0 overflow (both populated note & empty note states).
    {
        let backend = TestBackend::new(40, 28);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut hitmap = HitMap::new();
        let insp_rect = Rect::new(0, 0, 25, 28);
        terminal
            .draw(|f| {
                crate::ui::inspector::draw(f, insp_rect, &app, &ui, &mut hitmap);
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let mut insp_text = String::new();
        for y in 0..28u16 {
            for x in 25..40u16 {
                assert_eq!(
                    buf[(x, y)].symbol(),
                    " ",
                    "inspector overflowed past 25 cols at ({x},{y})"
                );
            }
            let mut x = 0u16;
            while x < 25 {
                let sym = buf[(x, y)].symbol();
                insp_text.push_str(sym);
                x += UnicodeWidthStr::width(sym).max(1) as u16;
            }
            insp_text.push('\n');
        }
        assert!(
            insp_text.contains("Tasks:") && insp_text.contains("0/1"),
            "25-col inspector must wrap and preserve Tasks stat:\n{insp_text}"
        );
        assert!(
            insp_text.contains("Linked Mentions"),
            "25-col inspector must render clamped Linked Mentions header:\n{insp_text}"
        );

        // Empty-note state at 25 cols must wrap `"Select a note to inspect."` without clipping.
        let mut empty_app = AppState::new(
            cfg.clone(),
            vault.clone(),
            Storage::open_in_memory().unwrap(),
            {
                let (ftx, _frx) = watch::channel(FocusTarget::default());
                let (ctx, _crx) = mpsc::unbounded_channel::<SyncCommand>();
                SyncController::from_channels(ftx, ctx)
            },
        );
        empty_app.active_note = None;
        let backend_empty = TestBackend::new(40, 20);
        let mut term_empty = Terminal::new(backend_empty).unwrap();
        let mut hm_empty = HitMap::new();
        term_empty
            .draw(|f| {
                crate::ui::inspector::draw(
                    f,
                    Rect::new(0, 0, 25, 20),
                    &empty_app,
                    &ui,
                    &mut hm_empty,
                );
            })
            .unwrap();
        let ebuf = term_empty.backend().buffer();
        let mut empty_text = String::new();
        for y in 0..20u16 {
            for x in 25..40u16 {
                assert_eq!(
                    ebuf[(x, y)].symbol(),
                    " ",
                    "empty inspector overflowed past 25 cols at ({x},{y})"
                );
            }
            for x in 0..25u16 {
                empty_text.push_str(ebuf[(x, y)].symbol());
            }
            empty_text.push('\n');
        }
        assert!(
            empty_text.contains("Select a note") && empty_text.contains("inspect."),
            "25-col empty inspector must wrap full message:\n{empty_text}"
        );
    }

    // 4. Sidebar TagHeader 0 overflow at narrow 24-col width.
    {
        ui.sidebar_tab = crate::models::SidebarTab::Tags;
        ui.active_tag_filter = Some(
            "아주긴한글태그이름_very_long_nested/subtag/architecture_2026_overflow_check"
                .to_string(),
        );
        let backend = TestBackend::new(40, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut hitmap = HitMap::new();
        let side_rect = Rect::new(0, 0, 24, 20);
        terminal
            .draw(|f| {
                crate::ui::sidebar::draw(f, side_rect, &app, &mut ui, &mut hitmap);
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        // Tonal themes draw a blank gutter column instead of the `│` right border.
        let edge = if ui.theme.supports_tonal_surfaces() && !ui.icons.is_ascii() {
            " "
        } else {
            "│"
        };
        let mut side_text = String::new();
        for y in 0..20u16 {
            // Right edge of sidebar must stay intact at x = 23 and columns 24..40 blank.
            assert_eq!(
                buf[(23, y)].symbol(),
                edge,
                "sidebar right border overwritten at row {y}"
            );
            for x in 24..40u16 {
                assert_eq!(
                    buf[(x, y)].symbol(),
                    " ",
                    "sidebar TagHeader overflowed past 24 cols at ({x},{y})"
                );
            }
            let mut x = 0u16;
            while x < 23 {
                let sym = buf[(x, y)].symbol();
                side_text.push_str(sym);
                x += UnicodeWidthStr::width(sym).max(1) as u16;
            }
            side_text.push('\n');
        }
        assert!(
            side_text.contains("▾") && side_text.contains("…") && side_text.contains("notes"),
            "narrow sidebar TagHeader must clamp with ellipsis and preserve count:\n{side_text}"
        );
    }
}

#[test]
fn incremental_canvas_cache_zero_invalidation_on_scroll_hover_selection_and_block_reuse() {
    use ratatui::{backend::TestBackend, Terminal};

    let md = concat!(
        "# Cache Parity Note\n\n",
        "First paragraph with **bold** text that is long enough to test selection prefix.\n\n",
        "- [ ] Task item one\n",
        "- [x] Task item two\n\n",
        "> [!tip] Callout Title\n",
        "> Callout body text.\n\n",
        "<div><p>Embedded HTML snippet</p></div>\n\n",
        "```rust\nfn main() {}\n```\n",
    );

    let tmp = tempfile::tempdir().unwrap();
    let vault = vault_from_dir(tmp.path(), Some("CacheVault"));
    let cfg = AppConfig {
        load_failed: true,
        ..AppConfig::default()
    };
    let storage = Storage::open_in_memory().unwrap();
    let (focus_tx, _focus_rx) = watch::channel(FocusTarget::default());
    let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel::<SyncCommand>();
    let sync_ctrl = SyncController::from_channels(focus_tx, cmd_tx);
    let mut app = AppState::new(cfg.clone(), vault, storage, sync_ctrl);
    let mut ui = UiState::from_config(&cfg);
    ui.page_width = PageWidthMode::Full;
    ui.canvas_follow_selected = false;

    let parsed = parse_markdown("Cache.md", "Cache Parity Note", md);
    let block_count = parsed.blocks.len();
    assert!(block_count >= 6);
    app.set_active_note(Some(NoteDetail {
        summary: NoteSummary {
            rel_path: "Cache.md".into(),
            title: "Cache Parity Note".into(),
            ..Default::default()
        },
        raw_markdown: md.to_string(),
        parsed,
        backlinks: Vec::new(),
        outgoing_links: Vec::new(),
        images: Vec::new(),
    }));

    let area = Rect::new(0, 0, 80, 30);
    let render_once = |app: &AppState, ui: &mut UiState| -> ratatui::buffer::Buffer {
        let mut terminal = Terminal::new(TestBackend::new(area.width, area.height)).unwrap();
        let mut hitmap = HitMap::new();
        terminal
            .draw(|f| draw(f, area, app, ui, &mut hitmap))
            .unwrap();
        terminal.backend().buffer().clone()
    };

    // 1. Initial render builds 1 note and all blocks once.
    ui.focus = Focus::Canvas;
    ui.canvas_selected_block = 1;
    let _ = render_once(&app, &mut ui);
    assert_eq!(ui.canvas_lines_cache.borrow().note_builds, 1);
    assert_eq!(ui.canvas_lines_cache.borrow().block_builds, block_count);

    // 2. Hover, scroll, selection movement across every block, and focus changes
    // must produce ZERO note rebuilds and ZERO block rebuilds.
    ui.hover.set_coords(20, 10);
    let _ = render_once(&app, &mut ui);
    ui.canvas_scroll = 3;
    let _ = render_once(&app, &mut ui);
    ui.canvas_scroll = 0;

    for sel_idx in 0..block_count {
        for focused in [true, false] {
            ui.focus = if focused {
                Focus::Canvas
            } else {
                Focus::Sidebar
            };
            ui.canvas_selected_block = sel_idx;
            let buf_cached = render_once(&app, &mut ui);

            // Verify 100% visual parity (symbols + bg + fg) against direct build_canvas_lines.
            let detail = app.active_note.as_ref().unwrap();
            let direct_lines =
                build_canvas_lines(detail, &app, &ui, &ui.theme, 78, sel_idx, focused);
            let mut direct_term = Terminal::new(TestBackend::new(area.width, area.height)).unwrap();
            direct_term
                .draw(|f| {
                    f.render_widget(
                        Block::default().style(Style::default().bg(ui.theme.bg_canvas)),
                        area,
                    );
                    for (i, rl) in direct_lines.iter().take(area.height as usize).enumerate() {
                        let row_rect = Rect::new(1, i as u16, 78, 1);
                        let bg = rl.bg_override.unwrap_or(ui.theme.bg_canvas);
                        f.render_widget(
                            Paragraph::new(rl.line.clone()).style(Style::default().bg(bg)),
                            row_rect,
                        );
                    }
                })
                .unwrap();
            let buf_direct = direct_term.backend().buffer();
            for y in 0..area.height {
                for x in 1..79u16 {
                    assert_eq!(
                        (
                            buf_cached[(x, y)].symbol(),
                            buf_cached[(x, y)].fg,
                            buf_cached[(x, y)].bg,
                            buf_cached[(x, y)].modifier,
                        ),
                        (
                            buf_direct[(x, y)].symbol(),
                            buf_direct[(x, y)].fg,
                            buf_direct[(x, y)].bg,
                            buf_direct[(x, y)].modifier,
                        ),
                        "mismatch at ({x},{y}) for sel={sel_idx} focused={focused}"
                    );
                }
            }
        }
    }
    assert_eq!(ui.canvas_lines_cache.borrow().note_builds, 1);
    assert_eq!(ui.canvas_lines_cache.borrow().block_builds, block_count);

    // 3. Mutating a single block (e.g. toggling one task) rebuilds ONLY the modified block
    // and reuses all unchanged blocks from the bounded FxHashMap block cache.
    let edited_md = md.replacen("- [ ] Task item one", "- [x] Task item one", 1);
    let edited_parsed = parse_markdown("Cache.md", "Cache Parity Note", &edited_md);
    app.set_active_note(Some(NoteDetail {
        summary: NoteSummary {
            rel_path: "Cache.md".into(),
            title: "Cache Parity Note".into(),
            ..Default::default()
        },
        raw_markdown: edited_md,
        parsed: edited_parsed,
        backlinks: Vec::new(),
        outgoing_links: Vec::new(),
        images: Vec::new(),
    }));
    app.bump_data_gen();
    let _ = render_once(&app, &mut ui);
    let cache = ui.canvas_lines_cache.borrow();
    assert_eq!(cache.note_builds, 2);
    assert_eq!(cache.block_builds, block_count + 1);
    assert_eq!(cache.block_hits, block_count - 1);
    drop(cache);

    // 4. Bounded LRU half-eviction prevents unbounded cache growth.
    let mut lru_cache = CanvasLinesCache::default();
    let empty_lines: Arc<[RenderedLine]> = Arc::from([]);
    for i in 0..(MAX_BLOCK_CACHE_ENTRIES + 50) {
        let f = lru_cache.bump_frame();
        let k = BlockRenderKey {
            block_hash: i as u64,
            env_sig: 1,
            width: 80,
            block_idx: 0,
            image_counter: 0,
            flags: 1,
        };
        lru_cache.insert_block(k, f, Arc::clone(&empty_lines));
    }
    assert!(lru_cache.blocks.len() <= MAX_BLOCK_CACHE_ENTRIES);
}

#[test]
fn footnote_refs_render_as_superscript_or_bracket_label() {
    use crate::ui::theme::Theme;

    let spans = [
        InlineSpan::Text { text: "ref".into() },
        InlineSpan::FootnoteRef { label: "1".into() },
        InlineSpan::Text {
            text: " many".into(),
        },
        InlineSpan::FootnoteRef { label: "12".into() },
        InlineSpan::Text {
            text: " named".into(),
        },
        InlineSpan::FootnoteRef {
            label: "note".into(),
        },
    ];
    let render = |theme: &Theme| -> String {
        inline::render_inline_spans(&spans, theme, false, ratatui::style::Style::default())
            .iter()
            .map(|s| s.content.as_ref())
            .collect()
    };
    assert_eq!(render(&Theme::obsidian_dark()), "ref¹ many¹² named[note]");
    assert_eq!(render(&Theme::no_color()), "ref[1] many[12] named[note]");

    // Definitions use the same marker in the note view and in `--print` output.
    let md = "ref[^1]\n\n[^1]: First note\n";
    for (theme, def) in [
        (Theme::obsidian_dark(), "¹ First note"),
        (Theme::no_color(), "[1] First note"),
    ] {
        let (detail, rendered) = render_note_lines_themed(md, "Footnotes", 80, Some(&theme));
        let view = lines_to_text(&rendered);
        let printed: Vec<String> = render_note_print_lines(
            &detail,
            &theme,
            bitefoundry_tui_chrome::IconSet::unicode(),
            80,
        )
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
        assert!(view.lines().any(|l| l.trim() == def), "{def} in:\n{view}");
        assert!(
            printed.iter().any(|l| l.trim() == def),
            "{def} in: {printed:?}"
        );
        assert!(!view.contains("[^1]") && !printed.iter().any(|l| l.contains("[^1]")));
    }
}
