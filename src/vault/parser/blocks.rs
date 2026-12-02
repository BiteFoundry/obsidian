use bitefoundry_html::pulldown_cmark::{CodeBlockKind, Event, Tag, TagEnd};

use crate::models::{HeadingEntry, InlineSpan, MarkdownLinkRef, NoteBlock, TaskEntry};

use super::{
    body_state::{
        ActiveFootnoteDef, ActiveImage, ActiveLink, ActiveListItem, ActiveTable, BlockContainer,
        BodyParserState, ListKind, PendingEmbed,
    },
    embeds::{
        build_standalone_embed_block, finalize_blockquote, heading_level_u8,
        looks_like_standalone_html_paragraph, map_alignment, push_html_embed_block,
        trim_trailing_space_spans,
    },
    extensions::apply_cross_span_highlights,
    parse_inline_spans, parse_single_task_line, spans_to_plain,
};

impl BodyParserState<'_> {
    pub(super) fn handle_code_block_event(&mut self, event: Event<'_>) {
        match event {
            Event::Text(t) | Event::Code(t) => {
                if let Some((_, _, _, ref mut code_buf)) = self.active_code {
                    code_buf.push_str(&t);
                }
            }
            Event::End(TagEnd::CodeBlock) => {
                let Some((language, is_indented, line_no, mut code)) = self.active_code.take()
                else {
                    return;
                };
                if code.ends_with('\n') {
                    code.pop();
                }
                if is_indented
                    && !code.trim().is_empty()
                    && code
                        .lines()
                        .filter(|l| !l.trim().is_empty())
                        .all(|l| parse_single_task_line(l).is_some())
                {
                    self.emit_indented_task_lines(&code, line_no);
                    return;
                }
                if !code.is_empty() {
                    self.plain_parts.push(code.clone());
                }
                if let Some(c) = self.containers.last_mut() {
                    c.push_block(NoteBlock::CodeBlock {
                        language,
                        code,
                        line_no,
                    });
                }
            }
            _ => {}
        }
    }

    fn emit_indented_task_lines(&mut self, code: &str, line_no: usize) {
        for (rel_idx, raw_line) in code.lines().enumerate() {
            if raw_line.trim().is_empty() {
                continue;
            }
            let task_ln = line_no + rel_idx;
            let orig_idx = task_ln.saturating_sub(self.body_start_idx + 1);
            let orig_line = self.body_lines.get(orig_idx).copied().unwrap_or(raw_line);
            let indent = orig_line
                .chars()
                .take_while(|&c| c == ' ' || c == '\t')
                .count();
            let trimmed = &orig_line[indent..];
            let after_bullet = trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))
                .or_else(|| trimmed.strip_prefix("+ "))
                .unwrap_or(trimmed);
            let (checked, content) = if let Some(r) = after_bullet.strip_prefix("[ ] ") {
                (false, r)
            } else if after_bullet == "[ ]" {
                (false, "")
            } else if let Some(r) = after_bullet
                .strip_prefix("[x] ")
                .or_else(|| after_bullet.strip_prefix("[X] "))
            {
                (true, r)
            } else {
                (true, "")
            };
            let spans = parse_inline_spans(
                content,
                task_ln,
                self.wikilinks,
                self.md_links,
                self.tag_set,
            );
            let clean_text = spans_to_plain(&spans).trim().to_string();
            if !clean_text.is_empty() {
                self.plain_parts.push(clean_text.clone());
            }
            self.tasks.push(TaskEntry {
                note_path: self.rel_path.to_string(),
                note_title: self.note_title.to_string(),
                line_no: task_ln,
                text: clean_text.clone(),
                checked,
            });
            if let Some(c) = self.containers.last_mut() {
                c.push_block(NoteBlock::Task {
                    checked,
                    indent,
                    text: clean_text,
                    spans,
                    line_no: task_ln,
                });
            }
        }
    }

    pub(super) fn handle_html_block_event(&mut self, event: Event<'_>) {
        match event {
            Event::Html(t) | Event::Text(t) => {
                if let Some((_, ref mut html_buf)) = self.active_html {
                    html_buf.push_str(&t);
                }
            }
            Event::End(TagEnd::HtmlBlock) => {
                if let Some((line_no, raw_html)) = self.active_html.take() {
                    push_html_embed_block(
                        raw_html,
                        line_no,
                        &mut self.containers,
                        self.plain_parts,
                    );
                }
            }
            _ => {}
        }
    }

    pub(super) fn handle_start_tag(&mut self, tag: Tag<'_>, range_start: usize, ev_line: usize) {
        match tag {
            Tag::Heading { level, .. } => {
                self.cur_spans.clear();
                self.active_heading = Some((heading_level_u8(level), ev_line));
            }
            Tag::Paragraph => self.start_paragraph(range_start, ev_line),
            Tag::BlockQuote(gfm_kind) => {
                self.flush_list_item_if_needed();
                self.containers.push(BlockContainer::BlockQuote {
                    gfm_kind,
                    blocks: Vec::new(),
                    line_no: ev_line,
                });
            }
            Tag::CodeBlock(kind) => {
                self.flush_list_item_if_needed();
                let (language, is_indented) = match kind {
                    CodeBlockKind::Fenced(info) => (info.trim().to_string(), false),
                    CodeBlockKind::Indented => (String::new(), true),
                };
                self.active_code = Some((language, is_indented, ev_line, String::new()));
            }
            Tag::HtmlBlock => {
                self.flush_list_item_if_needed();
                self.active_html = Some((ev_line, String::new()));
            }
            Tag::List(start_num) => {
                self.flush_list_item_if_needed();
                let kind = match start_num {
                    Some(n) => ListKind::Ordered(n),
                    None => ListKind::Unordered,
                };
                self.list_stack.push(kind);
            }
            Tag::Item => self.start_list_item(range_start, ev_line),
            Tag::Table(alignments) => {
                self.flush_list_item_if_needed();
                self.active_table = Some(ActiveTable {
                    line_no: ev_line,
                    alignments: alignments.into_iter().map(map_alignment).collect(),
                    headers: Vec::new(),
                    rows: Vec::new(),
                    in_head: false,
                    cur_row: Vec::new(),
                    in_cell: false,
                });
            }
            Tag::TableHead => {
                if let Some(t) = self.active_table.as_mut() {
                    t.in_head = true;
                    t.cur_row.clear();
                }
            }
            Tag::TableRow => {
                if let Some(t) = self.active_table.as_mut() {
                    t.cur_row.clear();
                }
            }
            Tag::TableCell => {
                if let Some(t) = self.active_table.as_mut() {
                    t.in_cell = true;
                    self.cur_spans.clear();
                }
            }
            Tag::FootnoteDefinition(label) => {
                self.flush_list_item_if_needed();
                self.cur_spans.clear();
                self.active_footnote = Some(ActiveFootnoteDef {
                    label: label.to_string(),
                    line_no: ev_line,
                    spans: Vec::new(),
                });
            }
            Tag::Strong => {
                let mut next = self.current_flags();
                next.bold = true;
                self.style_stack.push(next);
            }
            Tag::Emphasis => {
                let mut next = self.current_flags();
                next.italic = true;
                self.style_stack.push(next);
            }
            Tag::Strikethrough => {
                let mut next = self.current_flags();
                next.strike = true;
                self.style_stack.push(next);
            }
            Tag::Link {
                dest_url, title, ..
            } => {
                let title_opt = (!title.is_empty()).then(|| title.to_string());
                self.active_link = Some(ActiveLink {
                    url: dest_url.to_string(),
                    title: title_opt,
                    line_no: ev_line,
                    label_buf: String::new(),
                });
            }
            Tag::Image {
                dest_url, title, ..
            } => {
                let title_opt = (!title.is_empty()).then(|| title.to_string());
                self.active_image = Some(ActiveImage {
                    url: dest_url.to_string(),
                    title: title_opt,
                    line_no: ev_line,
                    alt_buf: String::new(),
                });
            }
            _ => {}
        }
    }

    fn start_paragraph(&mut self, range_start: usize, ev_line: usize) {
        if let Some(fn_def) = self.active_footnote.as_mut() {
            if !fn_def.spans.is_empty() {
                fn_def.spans.push(InlineSpan::LineBreak);
            }
        } else if self.item_stack.is_empty() || self.item_stack.last().is_some_and(|i| i.emitted) {
            self.cur_spans.clear();
            self.para_line_start_idx = 0;
            self.para_line_embed = None;
            self.para_line_has_other = false;
            self.para_line_no = ev_line;
            self.active_para = Some((range_start, ev_line, false));
        } else if !self.cur_spans.is_empty() {
            // Paragraph inside a loose list item: keep accumulating into item spans
            self.cur_spans.push(InlineSpan::LineBreak);
        }
    }

    fn start_list_item(&mut self, range_start: usize, ev_line: usize) {
        self.flush_list_item_if_needed();
        let ordered_number = match self.list_stack.last_mut() {
            Some(ListKind::Ordered(n)) => {
                let num = n.to_string();
                *n += 1;
                Some(num)
            }
            _ => None,
        };
        let indent = self.indent_at(range_start);
        self.cur_spans.clear();
        self.item_stack.push(ActiveListItem {
            line_no: ev_line,
            indent,
            ordered_number,
            task_checked: None,
            emitted: false,
        });
    }

    pub(super) fn handle_end_tag(&mut self, tag_end: TagEnd, range_end: usize) {
        match tag_end {
            TagEnd::Heading(_) => self.finish_heading(),
            TagEnd::Paragraph => self.finish_paragraph(range_end),
            TagEnd::BlockQuote(_) => self.finish_blockquote(),
            TagEnd::List(_) => {
                self.flush_list_item_if_needed();
                self.list_stack.pop();
            }
            TagEnd::Item => {
                self.flush_list_item_if_needed();
                self.item_stack.pop();
            }
            TagEnd::TableCell => self.finish_table_cell(),
            TagEnd::TableHead => {
                if let Some(t) = self.active_table.as_mut() {
                    t.headers = std::mem::take(&mut t.cur_row);
                    t.in_head = false;
                }
            }
            TagEnd::TableRow => {
                if let Some(t) = self.active_table.as_mut() {
                    let row = std::mem::take(&mut t.cur_row);
                    if t.in_head {
                        t.headers = row;
                    } else {
                        t.rows.push(row);
                    }
                }
            }
            TagEnd::Table => {
                if let Some(t) = self.active_table.take() {
                    if let Some(c) = self.containers.last_mut() {
                        c.push_block(NoteBlock::Table {
                            headers: t.headers,
                            rows: t.rows,
                            alignments: t.alignments,
                            line_no: t.line_no,
                        });
                    }
                }
            }
            TagEnd::FootnoteDefinition => self.finish_footnote(),
            TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough => {
                if self.style_stack.len() > 1 {
                    self.style_stack.pop();
                }
            }
            TagEnd::Link => self.finish_link(),
            TagEnd::Image => self.finish_image(),
            _ => {}
        }
    }

    fn finish_heading(&mut self) {
        let Some((level, line_no)) = self.active_heading.take() else {
            return;
        };
        let mut spans = std::mem::take(&mut self.cur_spans);
        apply_cross_span_highlights(&mut spans);
        let clean_text = spans_to_plain(&spans);
        self.headings.push(HeadingEntry {
            note_path: self.rel_path.to_string(),
            level,
            text: clean_text.clone(),
            line_no,
        });
        if !clean_text.is_empty() {
            self.plain_parts.push(clean_text.clone());
        }
        if let Some(c) = self.containers.last_mut() {
            c.push_block(NoteBlock::Heading {
                level,
                text: clean_text,
                spans,
                line_no,
            });
        }
    }

    fn finish_paragraph(&mut self, range_end: usize) {
        if let Some(fn_def) = self.active_footnote.as_mut() {
            let mut spans = std::mem::take(&mut self.cur_spans);
            apply_cross_span_highlights(&mut spans);
            fn_def.spans.extend(spans);
            return;
        }
        let Some((start_off, line_no, has_block_html_tag)) = self.active_para.take() else {
            return;
        };
        let embed_cand = self.para_line_embed.take();
        let line_has_other = self.para_line_has_other;
        let line_start = self.para_line_start_idx;
        self.para_line_start_idx = 0;
        self.para_line_has_other = false;

        let raw_slice = self.src.get(start_off..range_end).unwrap_or("").trim();
        if has_block_html_tag && looks_like_standalone_html_paragraph(raw_slice) {
            self.cur_spans.clear();
            push_html_embed_block(
                raw_slice.to_string(),
                line_no,
                &mut self.containers,
                self.plain_parts,
            );
            return;
        }
        if let Some(embed) = embed_cand.filter(|_| !line_has_other) {
            if let Some(eb) = build_standalone_embed_block(embed) {
                self.emit_prefix_paragraph_and_embed(line_start, eb);
                return;
            }
        }
        let spans = std::mem::take(&mut self.cur_spans);
        self.emit_paragraph_spans(spans, self.para_line_no);
    }

    fn emit_prefix_paragraph_and_embed(&mut self, line_start: usize, embed_block: NoteBlock) {
        let prefix_spans = trim_trailing_space_spans(&self.cur_spans[..line_start]);
        if !prefix_spans.is_empty() {
            self.emit_paragraph_spans(prefix_spans, self.para_line_no);
        }
        self.cur_spans.clear();
        if let Some(c) = self.containers.last_mut() {
            c.push_block(embed_block);
        }
    }

    fn emit_paragraph_spans(&mut self, mut spans: Vec<InlineSpan>, line_no: usize) {
        apply_cross_span_highlights(&mut spans);
        let plain = spans_to_plain(&spans);
        if !plain.trim().is_empty() {
            self.plain_parts.push(plain);
        }
        if !spans.is_empty() {
            if let Some(c) = self.containers.last_mut() {
                c.push_block(NoteBlock::Paragraph { spans, line_no });
            }
        }
    }

    fn finish_blockquote(&mut self) {
        self.flush_list_item_if_needed();
        if self.containers.len() <= 1 {
            return;
        }
        if let Some(BlockContainer::BlockQuote {
            gfm_kind,
            blocks,
            line_no,
        }) = self.containers.pop()
        {
            let finalized = finalize_blockquote(gfm_kind, blocks, line_no, self.plain_parts);
            if let Some(parent) = self.containers.last_mut() {
                parent.push_block(finalized);
            }
        }
    }

    fn finish_table_cell(&mut self) {
        let Some(t) = self.active_table.as_mut() else {
            return;
        };
        t.in_cell = false;
        let mut cell_spans = std::mem::take(&mut self.cur_spans);
        apply_cross_span_highlights(&mut cell_spans);
        let cell_plain = spans_to_plain(&cell_spans);
        if !cell_plain.trim().is_empty() {
            self.plain_parts.push(cell_plain);
        }
        t.cur_row.push(cell_spans);
    }

    fn finish_footnote(&mut self) {
        let Some(mut fn_def) = self.active_footnote.take() else {
            return;
        };
        if !self.cur_spans.is_empty() {
            let mut rem = std::mem::take(&mut self.cur_spans);
            apply_cross_span_highlights(&mut rem);
            fn_def.spans.extend(rem);
        }
        let plain = spans_to_plain(&fn_def.spans);
        if !plain.trim().is_empty() {
            self.plain_parts.push(plain);
        }
        if let Some(c) = self.containers.last_mut() {
            c.push_block(NoteBlock::FootnoteDef {
                label: fn_def.label,
                spans: fn_def.spans,
                line_no: fn_def.line_no,
            });
        }
    }

    fn finish_link(&mut self) {
        let Some(link) = self.active_link.take() else {
            return;
        };
        let label = if link.label_buf.is_empty() {
            link.url.clone()
        } else {
            link.label_buf
        };
        self.md_links.push(MarkdownLinkRef {
            label: label.clone(),
            url: link.url.clone(),
            title: link.title,
            is_image: false,
            line_no: link.line_no,
        });
        self.cur_spans.push(InlineSpan::ExternalLink {
            label,
            url: link.url,
        });
        if self.active_para.is_some() {
            self.para_line_has_other = true;
        }
    }

    fn finish_image(&mut self) {
        let Some(img) = self.active_image.take() else {
            return;
        };
        let alt = img.alt_buf;
        self.md_links.push(MarkdownLinkRef {
            label: alt.clone(),
            url: img.url.clone(),
            title: img.title,
            is_image: true,
            line_no: img.line_no,
        });
        let label = if alt.is_empty() {
            img.url.clone()
        } else {
            alt.clone()
        };
        let is_only_item = self.active_para.is_some()
            && self.cur_spans.len() == self.para_line_start_idx
            && !self.para_line_has_other
            && self.para_line_embed.is_none();
        self.cur_spans.push(InlineSpan::ExternalLink {
            label,
            url: img.url.clone(),
        });
        if is_only_item {
            self.para_line_embed = Some(PendingEmbed::MarkdownImage {
                alt,
                url: img.url,
                line_no: img.line_no,
            });
        } else if self.active_para.is_some() {
            self.para_line_has_other = true;
        }
    }

    pub(super) fn handle_soft_break(&mut self, range_end: usize) {
        if let Some(img) = self.active_image.as_mut() {
            img.alt_buf.push(' ');
            return;
        }
        if let Some(link) = self.active_link.as_mut() {
            link.label_buf.push(' ');
            return;
        }
        if let Some(embed) = self
            .para_line_embed
            .take_if(|_| self.active_para.is_some() && !self.para_line_has_other)
        {
            if let Some(eb) = build_standalone_embed_block(embed) {
                self.emit_prefix_paragraph_and_embed(self.para_line_start_idx, eb);
                self.para_line_start_idx = 0;
                self.para_line_has_other = false;
                self.para_line_no = self.line_no_at(range_end);
            } else {
                self.push_styled_text(" ".to_string());
                self.para_line_start_idx = self.cur_spans.len();
                self.para_line_embed = None;
                self.para_line_has_other = false;
            }
            return;
        }

        let is_callout_header_break = matches!(
            self.containers.last(),
            Some(BlockContainer::BlockQuote {
                gfm_kind: None,
                blocks,
                ..
            }) if blocks.is_empty()
        ) && !self.cur_spans.contains(&InlineSpan::LineBreak)
            && spans_to_plain(&self.cur_spans)
                .trim_start()
                .starts_with("[!");
        if is_callout_header_break {
            self.cur_spans.push(InlineSpan::LineBreak);
        } else {
            self.push_styled_text(" ".to_string());
        }
        if self.active_para.is_some() {
            self.para_line_start_idx = self.cur_spans.len();
            self.para_line_embed = None;
            self.para_line_has_other = false;
        }
    }
}
