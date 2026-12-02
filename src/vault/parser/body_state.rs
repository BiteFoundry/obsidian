use std::{collections::BTreeSet, ops::Range};

use bitefoundry_html::pulldown_cmark::{BlockQuoteKind, Event, Options, Parser};

use crate::models::{
    HeadingEntry, InlineSpan, MarkdownLinkRef, NoteBlock, TableAlignment, TaskEntry, WikilinkRef,
};

use super::{
    embeds::push_html_embed_block,
    extensions::{
        apply_cross_span_highlights, last_char_of_spans, scan_obsidian_extensions, ExtensionScanCtx,
    },
    preprocess::{line_index_at, BOLD_CLOSE_SENTINEL},
    spans_to_plain,
};

fn obsidian_cmark_options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_GFM
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_MATH
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct InlineStyleFlags {
    pub(super) bold: bool,
    pub(super) italic: bool,
    pub(super) strike: bool,
    pub(super) highlight: bool,
    pub(super) underline: bool,
}

impl InlineStyleFlags {
    pub(super) fn to_span(self, text: String) -> InlineSpan {
        if text.is_empty() {
            return InlineSpan::Text { text };
        }
        let active_count = (self.bold as u8)
            + (self.italic as u8)
            + (self.strike as u8)
            + (self.highlight as u8)
            + (self.underline as u8);
        match active_count {
            0 => InlineSpan::Text { text },
            1 => {
                if self.bold {
                    InlineSpan::Bold { text }
                } else if self.italic {
                    InlineSpan::Italic { text }
                } else if self.strike {
                    InlineSpan::Strikethrough { text }
                } else if self.highlight {
                    InlineSpan::Highlight { text }
                } else {
                    InlineSpan::Underline { text }
                }
            }
            _ => InlineSpan::Styled {
                text,
                bold: self.bold,
                italic: self.italic,
                strike: self.strike,
                highlight: self.highlight,
                underline: self.underline,
            },
        }
    }
}

#[derive(Debug, Clone)]
pub(super) enum PendingEmbed {
    Wikilink {
        target: String,
        heading: Option<String>,
        alias: Option<String>,
        line_no: usize,
    },
    MarkdownImage {
        alt: String,
        url: String,
        line_no: usize,
    },
}

#[derive(Debug, Clone)]
pub(super) enum BlockContainer {
    Root(Vec<NoteBlock>),
    BlockQuote {
        gfm_kind: Option<BlockQuoteKind>,
        blocks: Vec<NoteBlock>,
        line_no: usize,
    },
}

impl BlockContainer {
    pub(super) fn push_block(&mut self, block: NoteBlock) {
        match self {
            Self::Root(blocks) | Self::BlockQuote { blocks, .. } => blocks.push(block),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum ListKind {
    Unordered,
    Ordered(u64),
}

#[derive(Debug, Clone)]
pub(super) struct ActiveListItem {
    pub(super) line_no: usize,
    pub(super) indent: usize,
    pub(super) ordered_number: Option<String>,
    pub(super) task_checked: Option<bool>,
    pub(super) emitted: bool,
}

#[derive(Debug, Clone)]
pub(super) struct ActiveTable {
    pub(super) line_no: usize,
    pub(super) alignments: Vec<TableAlignment>,
    pub(super) headers: Vec<Vec<InlineSpan>>,
    pub(super) rows: Vec<Vec<Vec<InlineSpan>>>,
    pub(super) in_head: bool,
    pub(super) cur_row: Vec<Vec<InlineSpan>>,
    pub(super) in_cell: bool,
}

#[derive(Debug, Clone)]
pub(super) struct ActiveLink {
    pub(super) url: String,
    pub(super) title: Option<String>,
    pub(super) line_no: usize,
    pub(super) label_buf: String,
}

#[derive(Debug, Clone)]
pub(super) struct ActiveImage {
    pub(super) url: String,
    pub(super) title: Option<String>,
    pub(super) line_no: usize,
    pub(super) alt_buf: String,
}

#[derive(Debug, Clone)]
pub(super) struct ActiveFootnoteDef {
    pub(super) label: String,
    pub(super) line_no: usize,
    pub(super) spans: Vec<InlineSpan>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InlineHtmlTagKind {
    Style,
    Sub,
    Sup,
    Link,
}

pub(super) struct BodyParserState<'a> {
    pub(super) rel_path: &'a str,
    pub(super) note_title: &'a str,
    pub(super) src: &'a str,
    pub(super) body_lines: &'a [&'a str],
    pub(super) line_starts: &'a [usize],
    pub(super) body_start_idx: usize,
    pub(super) wikilinks: &'a mut Vec<WikilinkRef>,
    pub(super) md_links: &'a mut Vec<MarkdownLinkRef>,
    pub(super) tag_set: &'a mut BTreeSet<String>,
    pub(super) headings: &'a mut Vec<HeadingEntry>,
    pub(super) tasks: &'a mut Vec<TaskEntry>,
    pub(super) plain_parts: &'a mut Vec<String>,

    pub(super) containers: Vec<BlockContainer>,
    pub(super) style_stack: Vec<InlineStyleFlags>,
    pub(super) inline_html_stack: Vec<InlineHtmlTagKind>,
    pub(super) sub_depth: usize,
    pub(super) sup_depth: usize,

    pub(super) cur_spans: Vec<InlineSpan>,
    pub(super) pending_text: String,
    pub(super) pending_text_line: usize,

    pub(super) active_heading: Option<(u8, usize)>,
    pub(super) active_para: Option<(usize, usize, bool)>,
    pub(super) active_code: Option<(String, bool, usize, String)>,
    pub(super) active_html: Option<(usize, String)>,
    pub(super) active_table: Option<ActiveTable>,
    pub(super) active_link: Option<ActiveLink>,
    pub(super) active_image: Option<ActiveImage>,
    pub(super) active_footnote: Option<ActiveFootnoteDef>,

    pub(super) list_stack: Vec<ListKind>,
    pub(super) item_stack: Vec<ActiveListItem>,

    pub(super) para_line_start_idx: usize,
    pub(super) para_line_embed: Option<PendingEmbed>,
    pub(super) para_line_has_other: bool,
    pub(super) para_line_no: usize,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn parse_body_events(
    rel_path: &str,
    note_title: &str,
    src: &str,
    body_lines: &[&str],
    line_starts: &[usize],
    body_start_idx: usize,
    wikilinks: &mut Vec<WikilinkRef>,
    md_links: &mut Vec<MarkdownLinkRef>,
    tag_set: &mut BTreeSet<String>,
    headings: &mut Vec<HeadingEntry>,
    tasks: &mut Vec<TaskEntry>,
    plain_parts: &mut Vec<String>,
) -> Vec<NoteBlock> {
    let mut state = BodyParserState {
        rel_path,
        note_title,
        src,
        body_lines,
        line_starts,
        body_start_idx,
        wikilinks,
        md_links,
        tag_set,
        headings,
        tasks,
        plain_parts,
        containers: vec![BlockContainer::Root(Vec::new())],
        style_stack: vec![InlineStyleFlags::default()],
        inline_html_stack: Vec::new(),
        sub_depth: 0,
        sup_depth: 0,
        cur_spans: Vec::new(),
        pending_text: String::new(),
        pending_text_line: body_start_idx + 1,
        active_heading: None,
        active_para: None,
        active_code: None,
        active_html: None,
        active_table: None,
        active_link: None,
        active_image: None,
        active_footnote: None,
        list_stack: Vec::new(),
        item_stack: Vec::new(),
        para_line_start_idx: 0,
        para_line_embed: None,
        para_line_has_other: false,
        para_line_no: body_start_idx + 1,
    };

    for (event, range) in Parser::new_ext(src, obsidian_cmark_options()).into_offset_iter() {
        state.process_event(event, range);
    }
    state.flush_list_item_if_needed();

    match state.containers.into_iter().next() {
        Some(BlockContainer::Root(blocks)) => blocks,
        _ => Vec::new(),
    }
}

impl BodyParserState<'_> {
    pub(super) fn line_no_at(&self, offset: usize) -> usize {
        self.body_start_idx + line_index_at(self.line_starts, offset) + 1
    }

    pub(super) fn indent_at(&self, offset: usize) -> usize {
        let idx = line_index_at(self.line_starts, offset);
        self.body_lines
            .get(idx)
            .map(|l| l.chars().take_while(|&c| c == ' ' || c == '\t').count())
            .unwrap_or(0)
    }

    pub(super) fn current_flags(&self) -> InlineStyleFlags {
        self.style_stack.last().copied().unwrap_or_default()
    }

    pub(super) fn push_styled_text(&mut self, text: String) {
        if text.is_empty() {
            return;
        }
        if self.sub_depth > 0 {
            self.cur_spans.push(InlineSpan::Subscript { text });
        } else if self.sup_depth > 0 {
            self.cur_spans.push(InlineSpan::Superscript { text });
        } else {
            self.cur_spans.push(self.current_flags().to_span(text));
        }
    }

    pub(super) fn flush_pending_text(&mut self) {
        if self.pending_text.is_empty() {
            return;
        }
        let text = std::mem::take(&mut self.pending_text);
        if let Some(img) = self.active_image.as_mut() {
            img.alt_buf.push_str(&text);
            return;
        }
        if let Some(link) = self.active_link.as_mut() {
            link.label_buf.push_str(&text);
            return;
        }

        let flags = self.current_flags();
        let prev_char = last_char_of_spans(&self.cur_spans);
        let before_len = self.cur_spans.len();
        let mut extracted_embed: Option<PendingEmbed> = None;
        let scan_standalone = self.active_para.is_some()
            && before_len == self.para_line_start_idx
            && !self.para_line_has_other
            && self.para_line_embed.is_none();

        let mut ctx = ExtensionScanCtx {
            line_no: self.pending_text_line,
            flags,
            sub_depth: self.sub_depth,
            sup_depth: self.sup_depth,
            out: &mut self.cur_spans,
            wikilinks: self.wikilinks,
            md_links: self.md_links,
            tag_set: self.tag_set,
        };
        scan_obsidian_extensions(
            &text,
            prev_char,
            &mut ctx,
            scan_standalone.then_some(&mut extracted_embed),
        );

        if self.active_para.is_some() {
            let added = &self.cur_spans[before_len..];
            if scan_standalone && extracted_embed.is_some() && added.len() == 1 {
                self.para_line_embed = extracted_embed;
            } else if added.iter().any(|s| !s.plain_text().trim().is_empty()) {
                self.para_line_has_other = true;
            }
        }
    }

    pub(super) fn flush_list_item_if_needed(&mut self) {
        let Some(item) = self.item_stack.last_mut() else {
            return;
        };
        if item.emitted {
            return;
        }
        if self.cur_spans.is_empty() && item.task_checked.is_none() {
            return;
        }
        item.emitted = true;
        let line_no = item.line_no;
        let indent = item.indent;
        let task_checked = item.task_checked;
        let ordered_number = item.ordered_number.clone();

        let mut spans = std::mem::take(&mut self.cur_spans);
        apply_cross_span_highlights(&mut spans);
        let clean_text = spans_to_plain(&spans).trim().to_string();
        if !clean_text.is_empty() {
            self.plain_parts.push(clean_text.clone());
        }
        let block = if let Some(checked) = task_checked {
            self.tasks.push(TaskEntry {
                note_path: self.rel_path.to_string(),
                note_title: self.note_title.to_string(),
                line_no,
                text: clean_text.clone(),
                checked,
            });
            NoteBlock::Task {
                checked,
                indent,
                text: clean_text,
                spans,
                line_no,
            }
        } else if let Some(number) = ordered_number {
            NoteBlock::NumberedItem {
                number,
                indent,
                spans,
                line_no,
            }
        } else {
            NoteBlock::BulletItem {
                indent,
                spans,
                line_no,
            }
        };
        if let Some(container) = self.containers.last_mut() {
            container.push_block(block);
        }
    }

    fn process_event(&mut self, event: Event<'_>, range: Range<usize>) {
        if self.active_code.is_some() {
            self.handle_code_block_event(event);
            return;
        }
        if self.active_html.is_some() {
            self.handle_html_block_event(event);
            return;
        }
        if let Event::Text(ref t) = event {
            self.handle_text_event(t, &range);
            return;
        }

        self.flush_pending_text();
        let ev_line = self.line_no_at(range.start);

        match event {
            Event::Start(tag) => self.handle_start_tag(tag, range.start, ev_line),
            Event::End(tag_end) => self.handle_end_tag(tag_end, range.end),
            Event::Code(code) => self.handle_inline_code(&code),
            Event::InlineMath(math) => self.handle_inline_math(&math),
            Event::DisplayMath(math) => {
                self.cur_spans.push(InlineSpan::Math {
                    text: math.to_string(),
                    display: true,
                });
                if self.active_para.is_some() {
                    self.para_line_has_other = true;
                }
            }
            Event::FootnoteReference(label) => {
                self.cur_spans.push(InlineSpan::FootnoteRef {
                    label: label.to_string(),
                });
                if self.active_para.is_some() {
                    self.para_line_has_other = true;
                }
            }
            Event::InlineHtml(raw_tag) => self.handle_inline_html(&raw_tag, ev_line),
            Event::Html(raw_html) => {
                push_html_embed_block(
                    raw_html.to_string(),
                    ev_line,
                    &mut self.containers,
                    self.plain_parts,
                );
            }
            Event::SoftBreak => self.handle_soft_break(range.end),
            Event::HardBreak => self.handle_hard_break(),
            Event::Rule => {
                self.flush_list_item_if_needed();
                if let Some(c) = self.containers.last_mut() {
                    c.push_block(NoteBlock::Divider { line_no: ev_line });
                }
            }
            Event::TaskListMarker(checked) => {
                if let Some(item) = self.item_stack.last_mut() {
                    item.task_checked = Some(checked);
                }
            }
            Event::Text(_) => {}
        }
    }

    fn handle_text_event(&mut self, t: &str, range: &Range<usize>) {
        let is_escaped_punct = self.src.as_bytes().get(range.start) == Some(&b'\\')
            && range.len() == 2
            && t.len() == 1
            && t != "|";
        if is_escaped_punct {
            self.flush_pending_text();
            if let Some(img) = self.active_image.as_mut() {
                img.alt_buf.push_str(t);
            } else if let Some(link) = self.active_link.as_mut() {
                link.label_buf.push_str(t);
            } else {
                self.push_styled_text(t.to_string());
                if self.active_para.is_some() {
                    self.para_line_has_other = true;
                }
            }
        } else {
            if self.pending_text.is_empty() {
                self.pending_text_line = self.line_no_at(range.start);
            }
            let text = t.chars().filter(|&c| c != BOLD_CLOSE_SENTINEL);
            self.pending_text.extend(text);
        }
    }

    fn handle_inline_code(&mut self, code: &str) {
        if let Some(img) = self.active_image.as_mut() {
            img.alt_buf.push_str(code);
        } else if let Some(link) = self.active_link.as_mut() {
            link.label_buf.push_str(code);
        } else {
            self.cur_spans.push(InlineSpan::Code {
                text: code.to_string(),
            });
            if self.active_para.is_some() {
                self.para_line_has_other = true;
            }
        }
    }

    fn handle_inline_math(&mut self, math: &str) {
        if let Some(link) = self.active_link.as_mut() {
            link.label_buf.push_str(math);
        } else {
            self.cur_spans.push(InlineSpan::Math {
                text: math.to_string(),
                display: false,
            });
            if self.active_para.is_some() {
                self.para_line_has_other = true;
            }
        }
    }

    fn handle_hard_break(&mut self) {
        if let Some(img) = self.active_image.as_mut() {
            img.alt_buf.push(' ');
        } else if let Some(link) = self.active_link.as_mut() {
            link.label_buf.push(' ');
        } else {
            self.cur_spans.push(InlineSpan::LineBreak);
        }
    }
}
