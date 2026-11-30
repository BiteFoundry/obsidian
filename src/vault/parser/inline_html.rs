use crate::models::{InlineSpan, MarkdownLinkRef};

use super::body_state::{ActiveLink, BodyParserState, InlineHtmlTagKind, InlineStyleFlags};

impl BodyParserState<'_> {
    pub(super) fn handle_inline_html(&mut self, raw_tag: &str, line_no: usize) {
        let trimmed = raw_tag.trim();
        if trimmed.is_empty() || (trimmed.starts_with("<!--") && trimmed.ends_with("-->")) {
            return;
        }

        let inner = trimmed
            .strip_prefix('<')
            .and_then(|s| s.strip_suffix('>'))
            .unwrap_or("")
            .trim();
        if inner.is_empty() {
            return;
        }

        let is_closing = inner.starts_with('/');
        let tag_body = inner.trim_start_matches('/').trim_end_matches('/').trim();
        let tag_name = tag_body
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();

        match tag_name.as_str() {
            "br" => self.cur_spans.push(InlineSpan::LineBreak),
            "u" | "ins" => self.toggle_inline_html_style(is_closing, |f| f.underline = true),
            "mark" => self.toggle_inline_html_style(is_closing, |f| f.highlight = true),
            "b" | "strong" => self.toggle_inline_html_style(is_closing, |f| f.bold = true),
            "i" | "em" => self.toggle_inline_html_style(is_closing, |f| f.italic = true),
            "s" | "del" | "strike" => {
                self.toggle_inline_html_style(is_closing, |f| f.strike = true);
            }
            "sub" => self.toggle_sub(is_closing),
            "sup" => self.toggle_sup(is_closing),
            "a" => self.handle_inline_anchor(is_closing, tag_body, line_no),
            "div" | "details" | "summary" | "svg" | "canvas" | "style" | "script" | "iframe"
            | "form" | "button" | "input" | "select" | "textarea" | "table" => {
                if let Some((_, _, has_complex)) = self.active_para.as_mut() {
                    *has_complex = true;
                }
            }
            // Other benign inline tags (`<span>`, `<kbd>`, etc.) are silently stripped so raw tags never leak.
            _ => {}
        }
    }

    fn toggle_inline_html_style(
        &mut self,
        is_closing: bool,
        set_flag: impl FnOnce(&mut InlineStyleFlags),
    ) {
        if is_closing {
            if matches!(
                self.inline_html_stack.last(),
                Some(InlineHtmlTagKind::Style)
            ) {
                self.inline_html_stack.pop();
                if self.style_stack.len() > 1 {
                    self.style_stack.pop();
                }
            }
        } else {
            let mut next = self.style_stack.last().copied().unwrap_or_default();
            set_flag(&mut next);
            self.style_stack.push(next);
            self.inline_html_stack.push(InlineHtmlTagKind::Style);
        }
    }

    fn toggle_sub(&mut self, is_closing: bool) {
        if is_closing {
            self.sub_depth = self.sub_depth.saturating_sub(1);
            if matches!(self.inline_html_stack.last(), Some(InlineHtmlTagKind::Sub)) {
                self.inline_html_stack.pop();
            }
        } else {
            self.sub_depth += 1;
            self.inline_html_stack.push(InlineHtmlTagKind::Sub);
        }
    }

    fn toggle_sup(&mut self, is_closing: bool) {
        if is_closing {
            self.sup_depth = self.sup_depth.saturating_sub(1);
            if matches!(self.inline_html_stack.last(), Some(InlineHtmlTagKind::Sup)) {
                self.inline_html_stack.pop();
            }
        } else {
            self.sup_depth += 1;
            self.inline_html_stack.push(InlineHtmlTagKind::Sup);
        }
    }

    fn handle_inline_anchor(&mut self, is_closing: bool, tag_body: &str, line_no: usize) {
        if is_closing {
            if matches!(self.inline_html_stack.last(), Some(InlineHtmlTagKind::Link)) {
                self.inline_html_stack.pop();
            }
            if let Some(link) = self.active_link.take() {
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
        } else if let Some(href) = extract_html_attr(tag_body, "href") {
            self.active_link = Some(ActiveLink {
                url: href,
                title: extract_html_attr(tag_body, "title"),
                line_no,
                label_buf: String::new(),
            });
            self.inline_html_stack.push(InlineHtmlTagKind::Link);
        }
    }
}

fn extract_html_attr(tag_body: &str, attr_name: &str) -> Option<String> {
    let lower = tag_body.to_ascii_lowercase();
    let needle = format!("{attr_name}=");
    let pos = lower.find(&needle)?;
    let after = tag_body[pos + needle.len()..].trim_start();
    if let Some(rest) = after.strip_prefix('"') {
        let end = rest.find('"')?;
        Some(rest[..end].to_string())
    } else if let Some(rest) = after.strip_prefix('\'') {
        let end = rest.find('\'')?;
        Some(rest[..end].to_string())
    } else {
        let val: String = after
            .chars()
            .take_while(|c| !c.is_whitespace() && *c != '>')
            .collect();
        (!val.is_empty()).then_some(val)
    }
}
