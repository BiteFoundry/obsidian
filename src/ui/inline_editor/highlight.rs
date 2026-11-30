use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};

use crate::ui::theme::Theme;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LogicalLineKind {
    Normal,
    FrontmatterDelimiter,
    FrontmatterBody,
    CodeFenceOpen,
    CodeFenceClose,
    CodeBody,
}

#[derive(Debug, Clone)]
pub(super) struct LogicalLineInfo {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) kind: LogicalLineKind,
}

pub(super) fn build_line_context(text: &str) -> Vec<LogicalLineInfo> {
    let mut infos = Vec::new();
    let mut start = 0usize;
    let mut line_idx = 0usize;
    let mut in_frontmatter = false;
    let mut in_code_fence: Option<(char, usize)> = None;

    let mut push_line = |s: usize, e: usize| {
        let raw = text.get(s..e).unwrap_or("");
        let trimmed = raw.trim();
        let kind = if line_idx == 0 && trimmed == "---" {
            in_frontmatter = true;
            LogicalLineKind::FrontmatterDelimiter
        } else if in_frontmatter {
            if trimmed == "---" || trimmed == "..." {
                in_frontmatter = false;
                LogicalLineKind::FrontmatterDelimiter
            } else {
                LogicalLineKind::FrontmatterBody
            }
        } else if let Some((fence_ch, fence_len)) = in_code_fence {
            let close_len = trimmed.chars().take_while(|&c| c == fence_ch).count();
            if close_len >= fence_len && trimmed[close_len..].trim().is_empty() {
                in_code_fence = None;
                LogicalLineKind::CodeFenceClose
            } else {
                LogicalLineKind::CodeBody
            }
        } else if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let fence_ch = trimmed.chars().next().unwrap_or('`');
            let fence_len = trimmed.chars().take_while(|&c| c == fence_ch).count();
            in_code_fence = Some((fence_ch, fence_len));
            LogicalLineKind::CodeFenceOpen
        } else {
            LogicalLineKind::Normal
        };
        infos.push(LogicalLineInfo {
            start: s,
            end: e,
            kind,
        });
        line_idx += 1;
    };

    for (idx, ch) in text.char_indices() {
        if ch == '\n' {
            push_line(start, idx);
            start = idx + 1;
        }
    }
    push_line(start, text.len());
    infos
}

pub(super) fn find_logical_line(
    ctx: &[LogicalLineInfo],
    byte_pos: usize,
) -> Option<&LogicalLineInfo> {
    let idx = ctx
        .partition_point(|info| info.end < byte_pos)
        .min(ctx.len().saturating_sub(1));
    ctx.get(idx)
}

/// Highlights a single soft-wrapped raw visual slice `text[start..end]` with clean Markdown syntax
/// colors while preserving exact display widths (`\t` -> 4 spaces) and selection overlay.
pub(super) fn highlight_visual_slice(
    text: &str,
    start: usize,
    end: usize,
    ctx: &[LogicalLineInfo],
    selection: Option<(usize, usize)>,
    theme: &Theme,
) -> Line<'static> {
    let Some(info) = find_logical_line(ctx, start) else {
        return Line::from("");
    };
    let line_text = text.get(info.start..info.end).unwrap_or("");
    let line_len = line_text.len();

    // Compute per-byte style for the logical line (only called for visible rows)
    let base_style = Style::default().fg(theme.fg_primary);
    let mut byte_styles = vec![base_style; line_len];

    match info.kind {
        LogicalLineKind::FrontmatterDelimiter => {
            byte_styles.fill(theme.muted_style());
        }
        LogicalLineKind::FrontmatterBody => {
            if let Some(colon) = line_text.find(':') {
                let key_style = Style::default()
                    .fg(theme.accent_soft)
                    .add_modifier(Modifier::BOLD);
                let val_style = Style::default().fg(theme.fg_secondary);
                for st in &mut byte_styles[..=colon] {
                    *st = key_style;
                }
                for st in &mut byte_styles[colon + 1..] {
                    *st = val_style;
                }
            } else {
                byte_styles.fill(Style::default().fg(theme.fg_secondary));
            }
        }
        LogicalLineKind::CodeFenceOpen | LogicalLineKind::CodeFenceClose => {
            byte_styles.fill(
                Style::default()
                    .fg(theme.code_fg)
                    .add_modifier(Modifier::DIM),
            );
        }
        LogicalLineKind::CodeBody => {
            byte_styles.fill(Style::default().fg(theme.code_fg));
        }
        LogicalLineKind::Normal => {
            style_normal_markdown_line(line_text, &mut byte_styles, theme);
        }
    }

    let slice = text.get(start..end).unwrap_or("");
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut run = String::new();
    let mut run_style: Option<Style> = None;

    for (rel_off, ch) in slice.char_indices() {
        let abs_pos = start + rel_off;
        let line_off = abs_pos.saturating_sub(info.start);
        let selected = selection
            .map(|(from, to)| abs_pos >= from && abs_pos < to)
            .unwrap_or(false);
        let style = if selected {
            theme.selection()
        } else {
            byte_styles.get(line_off).copied().unwrap_or(base_style)
        };

        if let Some(prev) = run_style {
            if prev != style && !run.is_empty() {
                spans.push(Span::styled(std::mem::take(&mut run), prev));
            }
        }
        run_style = Some(style);
        if ch == '\t' {
            run.push_str("    ");
        } else {
            run.push(ch);
        }
    }

    if !run.is_empty() {
        spans.push(Span::styled(run, run_style.unwrap_or(base_style)));
    }
    if spans.is_empty() {
        Line::from("")
    } else {
        Line::from(spans)
    }
}

fn style_normal_markdown_line(line: &str, styles: &mut [Style], theme: &Theme) {
    let trimmed_start = line.len() - line.trim_start().len();
    let rest = &line[trimmed_start..];

    // 1. ATX Headings (`#`..`###### `)
    let hashes = rest.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes)
        && rest
            .as_bytes()
            .get(hashes)
            .is_none_or(|&b| b == b' ' || b == b'\t')
    {
        let h_style = match hashes {
            1 => Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
            2 => Style::default()
                .fg(theme.accent_soft)
                .add_modifier(Modifier::BOLD),
            _ => Style::default()
                .fg(theme.fg_primary)
                .add_modifier(Modifier::BOLD),
        };
        styles.fill(h_style);
        apply_inline_highlights(line, trimmed_start + hashes, styles, theme);
        return;
    }

    // 2. Blockquotes & Obsidian Callouts (`> [!tip] ...`)
    if let Some(after_gt) = rest.strip_prefix('>') {
        styles[trimmed_start..].fill(theme.quote_style());
        styles[trimmed_start] = Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD);
        let ws = after_gt.len() - after_gt.trim_start().len();
        let after_ws = &after_gt[ws..];
        if after_ws.starts_with("[!") {
            if let Some(close) = after_ws.find(']') {
                let tag_start = trimmed_start + 1 + ws;
                let tag_end = (tag_start + close + 1).min(styles.len());
                let callout_style = Style::default().fg(theme.info).add_modifier(Modifier::BOLD);
                styles[tag_start..tag_end].fill(callout_style);
            }
        }
        apply_inline_highlights(line, trimmed_start + 1, styles, theme);
        return;
    }

    // 3. Task checkboxes (`- [ ] `, `- [x] `, `* [ ] `, `+ [x] `)
    for prefix in ["- ", "* ", "+ "] {
        if let Some(after_bullet) = rest.strip_prefix(prefix) {
            let bullet_end = trimmed_start + prefix.len();
            styles[trimmed_start..bullet_end].fill(Style::default().fg(theme.accent_soft));
            if after_bullet.starts_with("[ ]") {
                let cb_end = (bullet_end + 3).min(styles.len());
                styles[bullet_end..cb_end].fill(
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                );
                apply_inline_highlights(line, cb_end, styles, theme);
                return;
            } else if after_bullet.starts_with("[x]") || after_bullet.starts_with("[X]") {
                let cb_end = (bullet_end + 3).min(styles.len());
                styles[bullet_end..cb_end].fill(
                    Style::default()
                        .fg(theme.success)
                        .add_modifier(Modifier::BOLD),
                );
                if cb_end < styles.len() {
                    styles[cb_end..].fill(theme.muted_style());
                }
                apply_inline_highlights(line, cb_end, styles, theme);
                return;
            }
            apply_inline_highlights(line, bullet_end, styles, theme);
            return;
        }
    }

    // 4. Inline highlights on ordinary paragraphs
    apply_inline_highlights(line, 0, styles, theme);
}

fn apply_inline_highlights(line: &str, start_from: usize, styles: &mut [Style], theme: &Theme) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = start_from.min(len);

    while i < len {
        // Inline code `` `...` ``
        if bytes[i] == b'`' {
            if let Some(rel_end) = line[i + 1..].find('`') {
                let code_end = i + 1 + rel_end + 1;
                styles[i..code_end].fill(theme.code_style());
                i = code_end;
                continue;
            }
        }

        // Wikilinks / embeds: `![[...]]` or `[[...]]`
        let is_embed =
            i + 2 < len && bytes[i] == b'!' && bytes[i + 1] == b'[' && bytes[i + 2] == b'[';
        let is_wiki = i + 1 < len && bytes[i] == b'[' && bytes[i + 1] == b'[';
        if is_embed || is_wiki {
            let open_len = if is_embed { 3 } else { 2 };
            if let Some(rel_close) = line[i + open_len..].find("]]") {
                let link_end = i + open_len + rel_close + 2;
                styles[i..link_end].fill(theme.wikilink_style(true));
                i = link_end;
                continue;
            }
        }

        // Bold `**...**`
        if line[i..].starts_with("**") {
            if let Some(rel_end) = line[i + 2..].find("**") {
                if rel_end > 0 {
                    let end = i + 2 + rel_end + 2;
                    for st in &mut styles[i..end] {
                        *st = st.add_modifier(Modifier::BOLD);
                    }
                    i = end;
                    continue;
                }
            }
        }

        // Strikethrough `~~...~~`
        if line[i..].starts_with("~~") {
            if let Some(rel_end) = line[i + 2..].find("~~") {
                if rel_end > 0 {
                    let end = i + 2 + rel_end + 2;
                    styles[i..end].fill(theme.muted_style().add_modifier(Modifier::CROSSED_OUT));
                    i = end;
                    continue;
                }
            }
        }

        // Inline `#tag` (must be at line start or preceded by whitespace/opening punct)
        if bytes[i] == b'#' {
            let valid_prev = i == 0
                || bytes[i - 1].is_ascii_whitespace()
                || matches!(bytes[i - 1], b'(' | b'[' | b',' | b';');
            if valid_prev && i + 1 < len {
                let mut end = i + 1;
                for (off, ch) in line[i + 1..].char_indices() {
                    if ch.is_alphanumeric() || matches!(ch, '_' | '-' | '/') {
                        end = i + 1 + off + ch.len_utf8();
                    } else {
                        break;
                    }
                }
                if end > i + 1 {
                    let tag_style = Style::default()
                        .fg(theme.tag_fg)
                        .add_modifier(Modifier::BOLD);
                    styles[i..end].fill(tag_style);
                    i = end;
                    continue;
                }
            }
        }

        // Advance by one UTF-8 char
        let ch_len = line[i..].chars().next().map(char::len_utf8).unwrap_or(1);
        i += ch_len;
    }
}
