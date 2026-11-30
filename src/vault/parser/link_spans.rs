//! Surgical byte-span helpers shared with `vault::fs` byte-preserving link rewriter.

pub(crate) fn is_code_fence_opener(trimmed: &str) -> Option<(char, usize)> {
    if trimmed.starts_with("```") {
        let flen = trimmed.bytes().take_while(|&b| b == b'`').count();
        return (!trimmed[flen..].contains('`')).then_some(('`', flen));
    }
    if trimmed.starts_with("~~~") {
        let flen = trimmed.bytes().take_while(|&b| b == b'~').count();
        return Some(('~', flen));
    }
    None
}

pub(crate) fn find_inline_code_end(line: &str, start: usize) -> Option<usize> {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let ticks = bytes[start..].iter().take_while(|&&b| b == b'`').count();
    if ticks == 0 {
        return None;
    }
    let mut k = start + ticks;
    while k < len {
        if bytes[k] == b'`' {
            let close_ticks = bytes[k..].iter().take_while(|&&b| b == b'`').count();
            k += close_ticks;
            if close_ticks == ticks {
                return Some(k);
            }
        } else {
            k += 1;
        }
    }
    None
}

pub(crate) fn find_matching_bracket(line: &str, open_bracket: usize) -> Option<usize> {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut j = open_bracket + 1;
    let mut depth = 1usize;
    while j < len {
        if bytes[j] == b'\\' && j + 1 < len {
            j += 2;
            continue;
        }
        if bytes[j] == b'`' {
            if let Some(end) = find_inline_code_end(line, j) {
                j = end;
            } else {
                j += bytes[j..].iter().take_while(|&&b| b == b'`').count();
            }
            continue;
        }
        if bytes[j] == b'[' {
            depth += 1;
            j += 1;
        } else if bytes[j] == b']' {
            depth -= 1;
            if depth == 0 {
                return Some(j);
            }
            j += 1;
        } else {
            j += 1;
        }
    }
    None
}

pub(crate) struct MarkdownLinkDest {
    pub dest_start: usize,
    pub dest_end: usize,
    pub angle_bracketed: bool,
    pub close_end: usize,
}

pub(crate) fn parse_inline_markdown_link_dest(
    line: &str,
    open_paren: usize,
) -> Option<MarkdownLinkDest> {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut j = open_paren + 1;
    while j < len && matches!(bytes[j], b' ' | b'\t') {
        j += 1;
    }
    if j >= len {
        return None;
    }

    let (dest_start, dest_end, angle_bracketed, after_dest) = if bytes[j] == b'<' {
        parse_angle_dest(bytes, j)?
    } else {
        parse_plain_dest(bytes, j)?
    };

    j = after_dest;
    let ws_start = j;
    while j < len && matches!(bytes[j], b' ' | b'\t') {
        j += 1;
    }
    if j < len && bytes[j] == b')' {
        return Some(MarkdownLinkDest {
            dest_start,
            dest_end,
            angle_bracketed,
            close_end: j + 1,
        });
    }

    if j > ws_start && j < len {
        let close_end = parse_optional_link_title(bytes, j)?;
        return Some(MarkdownLinkDest {
            dest_start,
            dest_end,
            angle_bracketed,
            close_end,
        });
    }

    None
}

fn parse_angle_dest(bytes: &[u8], start_angle: usize) -> Option<(usize, usize, bool, usize)> {
    let len = bytes.len();
    let start = start_angle + 1;
    let mut j = start;
    while j < len {
        if bytes[j] == b'\\' && j + 1 < len {
            j += 2;
            continue;
        }
        if bytes[j] == b'>' {
            return Some((start, j, true, j + 1));
        }
        if matches!(bytes[j], b'<' | b'\n' | b'\r') {
            return None;
        }
        j += 1;
    }
    None
}

fn parse_plain_dest(bytes: &[u8], start: usize) -> Option<(usize, usize, bool, usize)> {
    let len = bytes.len();
    let mut j = start;
    let mut paren_depth = 0usize;
    while j < len {
        if bytes[j] == b'\\' && j + 1 < len && bytes[j + 1].is_ascii_punctuation() {
            j += 2;
            continue;
        }
        if bytes[j] <= b' ' || bytes[j] == 0x7F {
            break;
        }
        if bytes[j] == b'(' {
            paren_depth += 1;
            j += 1;
        } else if bytes[j] == b')' {
            if paren_depth == 0 {
                break;
            }
            paren_depth -= 1;
            j += 1;
        } else {
            j += 1;
        }
    }
    if paren_depth != 0 {
        return None;
    }
    Some((start, j, false, j))
}

fn parse_optional_link_title(bytes: &[u8], start: usize) -> Option<usize> {
    let len = bytes.len();
    let close_delim = match bytes[start] {
        b'"' => b'"',
        b'\'' => b'\'',
        b'(' => b')',
        _ => return None,
    };
    let is_paren_title = bytes[start] == b'(';
    let mut j = start + 1;
    let mut closed = false;
    while j < len {
        if bytes[j] == b'\\' && j + 1 < len {
            j += 2;
            continue;
        }
        if is_paren_title && bytes[j] == b'(' {
            return None;
        }
        if bytes[j] == close_delim {
            j += 1;
            closed = true;
            break;
        }
        j += 1;
    }
    if !closed {
        return None;
    }
    while j < len && matches!(bytes[j], b' ' | b'\t') {
        j += 1;
    }
    (j < len && bytes[j] == b')').then_some(j + 1)
}
