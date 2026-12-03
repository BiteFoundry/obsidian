use ratatui::{backend::TestBackend, style::Modifier, Terminal};
use unicode_width::UnicodeWidthStr;

use super::*;
use crate::ui::{
    action::Action,
    hitmap::{ButtonId, HitMap, HitTarget},
    theme::Theme,
};
fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
    terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect()
}

fn buffer_row_text(terminal: &Terminal<TestBackend>, row: u16) -> String {
    let buf = terminal.backend().buffer();
    let width = buf.area.width;
    let mut out = String::new();
    let mut x = 0u16;
    while x < width {
        let sym = buf[(x, row)].symbol();
        let w = UnicodeWidthStr::width(sym).max(1) as u16;
        out.push_str(sym);
        x += w;
    }
    out.trim_end().to_string()
}

#[test]
fn test_inline_editor_multiline_korean_utf8_dirty_undo_redo_and_crlf() {
    let mut ed =
        InlineNoteEditor::new("Projects/회의록.md", "회의록", "# 제목\r\n\r\n기존 내용", 0);
    assert!(!ed.dirty);
    assert_eq!(ed.save_status, InlineSaveStatus::Saved);
    assert_eq!(ed.mode, EditorMode::Rendered);
    // Rendered mode snaps entry cursor past `# ` onto `'제'` (col 3)
    assert_eq!(ed.cursor_line_col(), (1, 3));

    // Move to end of line 1, insert newline, Tab (2 spaces), and Korean UTF-8
    assert_eq!(
        ed.handle_edit_action(&Action::CursorEnd),
        InlineEditEvent::CursorOrScrollChanged
    );
    assert_eq!(
        ed.handle_edit_action(&Action::Newline),
        InlineEditEvent::TextChanged
    );
    assert_eq!(
        ed.handle_edit_action(&Action::Tab),
        InlineEditEvent::TextChanged
    );
    for ch in "한글 편집".chars() {
        assert_eq!(
            ed.handle_edit_action(&Action::Input(ch)),
            InlineEditEvent::TextChanged
        );
    }
    assert!(ed.dirty);
    assert!(ed.dirty_since.is_some());
    assert_eq!(ed.save_status, InlineSaveStatus::Editing);
    assert_eq!(ed.composer.text(), "# 제목\n  한글 편집\n\n기존 내용");
    assert_eq!(ed.cursor_line_col(), (2, 8));

    // CRLF preservation on disk_markdown()
    assert_eq!(ed.disk_markdown(), "# 제목\r\n  한글 편집\r\n\r\n기존 내용");

    // Undo removes the last typed word; Redo restores it
    assert_eq!(
        ed.handle_edit_action(&Action::Undo),
        InlineEditEvent::TextChanged
    );
    assert_eq!(ed.composer.text(), "# 제목\n  한글 \n\n기존 내용");
    assert_eq!(
        ed.handle_edit_action(&Action::Redo),
        InlineEditEvent::TextChanged
    );
    assert_eq!(ed.composer.text(), "# 제목\n  한글 편집\n\n기존 내용");

    // Mark saved resets dirty flags and status
    ed.mark_saved();
    assert!(!ed.dirty);
    assert!(ed.dirty_since.is_none());
    assert_eq!(ed.save_status, InlineSaveStatus::Saved);
}

#[test]
fn mixed_line_endings_survive_text_edits_and_undo() {
    let raw = "# One\r\nTwo\nThree\r\nFour";
    let mut editor = InlineNoteEditor::new("Test.md", "Test", raw, 0);
    editor.mode = EditorMode::LivePreview;
    editor.composer.set_cursor(0);
    editor.handle_edit_action(&Action::Input('!'));
    assert_eq!(editor.disk_markdown(), format!("!{raw}"));
    editor.composer.set_cursor_line(2);
    editor.handle_edit_action(&Action::Backspace);
    assert_eq!(editor.disk_markdown(), "!# One\r\nTwoThree\r\nFour");
    editor.handle_edit_action(&Action::Undo);
    assert_eq!(editor.disk_markdown(), format!("!{raw}"));
    editor.handle_edit_action(&Action::Redo);
    assert_eq!(editor.disk_markdown(), "!# One\r\nTwoThree\r\nFour");
    editor.handle_edit_action(&Action::Newline);
    assert_eq!(editor.disk_markdown(), "!# One\r\nTwo\r\nThree\r\nFour");
}

#[test]
fn test_inline_editor_renders_header_pills_syntax_highlighting_click_to_cursor_and_scroll() {
    let md = [
        "# Heading One",
        "Link to [[Target]] and #livetag and `code()`",
        "- [ ] Open task",
        "- [x] Done task",
        "> [!tip] Callout line",
        "한글 테스트",
    ]
    .join("\n")
        + "\n"
        + &(1..=40)
            .map(|i| format!("Line {i}: extra scrollable body"))
            .collect::<Vec<_>>()
            .join("\n");

    let mut ed = InlineNoteEditor::new("Notes/Live.md", "Live", &md, 0);
    let theme = Theme::obsidian_dark();
    let mut hitmap = HitMap::new();
    let mut terminal = Terminal::new(TestBackend::new(86, 20)).unwrap();

    let mut cursor = None;
    terminal
        .draw(|f| {
            hitmap.clear();
            cursor = ed.draw(f, f.area(), &theme, &mut hitmap);
        })
        .unwrap();

    assert!(
        cursor.is_some(),
        "inline editor must expose live terminal cursor"
    );
    let screen = buffer_text(&terminal);
    assert!(screen.contains("✎ EDITING"));
    assert!(screen.contains("✓ Auto-saved"));
    assert!(screen.contains("[Render]"));
    assert!(screen.contains("[✓ Done]"));
    assert!(screen.contains("[Ctrl+S Save]"));
    assert!(screen.contains("[Ext $EDITOR]"));
    assert!(screen.contains("Ln 1, Col 3"));
    assert!(hitmap
        .region_of(HitTarget::Button(ButtonId::ToggleEditorMode))
        .is_some());
    assert!(hitmap
        .region_of(HitTarget::Button(ButtonId::FinishInlineEdit))
        .is_some());
    assert!(hitmap
        .region_of(HitTarget::Button(ButtonId::SaveInlineEdit))
        .is_some());
    assert!(hitmap
        .region_of(HitTarget::Button(ButtonId::EditExternal))
        .is_some());
    assert!(hitmap.region_of(HitTarget::InlineEditorBody).is_some());

    // Verify syntax highlighting colored Heading 1 differently from body text
    let buf = terminal.backend().buffer();
    let h1_cell = &buf[(0u16, 1u16)];
    assert_eq!(h1_cell.fg, theme.accent);

    // Mouse click on line 6 ("한글 테스트"), display col 2 -> places cursor on second Korean char '글'
    assert!(ed.place_cursor_at_screen_pos(2, 6));
    assert_eq!(ed.cursor_line_col(), (6, 2));

    // Mouse wheel scrolls editor viewport smoothly
    ed.handle_edit_action(&Action::MouseScrollDown { col: 10, row: 5 });
    assert!(!ed.follow_cursor);
    terminal
        .draw(|f| {
            hitmap.clear();
            ed.draw(f, f.area(), &theme, &mut hitmap);
        })
        .unwrap();
    assert_eq!(ed.scroll_y, 3);
}

#[test]
fn test_live_preview_hides_inactive_delimiters_and_reveals_active_line_with_cjk_cursor() {
    let md = [
        "# Title Heading",
        "Body with **bold**, *italic*, `code()`, ~~gone~~, [[WikiPage]], #rust",
        "- [ ] Pending task",
        "- [x] Completed task",
        "- Bullet item",
        "> Blockquote line",
        "---",
        "한글 커서",
    ]
    .join("\n");

    let mut ed = InlineNoteEditor::new("Notes/Preview.md", "Preview", &md, 0);
    assert_eq!(ed.mode, EditorMode::Rendered);
    ed.toggle_mode();
    assert_eq!(ed.mode, EditorMode::LivePreview);

    // Place cursor on line 8 ("한글 커서") right on '글' (byte offset of '글')
    let line8_start = md.rfind("한글 커서").unwrap();
    let geul_pos = line8_start + '한'.len_utf8();
    ed.composer.set_cursor(geul_pos);

    let theme = Theme::obsidian_dark();
    let mut hitmap = HitMap::new();
    let mut terminal = Terminal::new(TestBackend::new(86, 16)).unwrap();
    let mut cursor = None;
    terminal
        .draw(|f| {
            hitmap.clear();
            cursor = ed.draw(f, f.area(), &theme, &mut hitmap);
        })
        .unwrap();

    // Inactive lines (rows 1..=7) hide raw delimiters and render rich Markdown:
    assert_eq!(buffer_row_text(&terminal, 1), "Title Heading");
    let row2 = buffer_row_text(&terminal, 2);
    assert!(row2.contains("Body with bold, italic, code(), gone, WikiPage, #rust"));
    assert!(!row2.contains("**"));
    assert!(!row2.contains("~~"));
    assert!(!row2.contains("[["));
    assert!(!row2.contains('`'));

    let row3 = buffer_row_text(&terminal, 3);
    assert!(row3.starts_with("☐ Pending task"));
    assert!(!row3.contains("- [ ]"));

    let row4 = buffer_row_text(&terminal, 4);
    assert!(row4.starts_with("☑ Completed task"));
    assert!(!row4.contains("- [x]"));
    // Completed task text carries dim + crossed-out modifiers
    let done_text_cell = &terminal.backend().buffer()[(2u16, 4u16)];
    assert!(done_text_cell.modifier.contains(Modifier::CROSSED_OUT));
    assert!(done_text_cell.modifier.contains(Modifier::DIM));

    assert_eq!(buffer_row_text(&terminal, 5), "• Bullet item");
    assert_eq!(buffer_row_text(&terminal, 6), "┃ Blockquote line");
    assert!(buffer_row_text(&terminal, 7).starts_with("──────────"));

    // Active line (row 8): raw text + exact Korean/CJK wide-char hardware cursor `(2, 8)`
    // ('한' has display width 2, body starts at y=1 -> row index 7 is y=8)
    assert_eq!(buffer_row_text(&terminal, 8), "한글 커서");
    assert_eq!(cursor, Some((2, 8)));

    // Move cursor to line 1 ("# Title Heading") -> line 1 reveals raw `# Title Heading`
    ed.composer.set_cursor(0);
    terminal
        .draw(|f| {
            hitmap.clear();
            cursor = ed.draw(f, f.area(), &theme, &mut hitmap);
        })
        .unwrap();
    assert_eq!(buffer_row_text(&terminal, 1), "# Title Heading");
    assert_eq!(cursor, Some((0, 1)));

    // Clicking on 'b' of rendered "bold" on inactive row 2 places cursor inside `**bold**`!
    let bold_col = buffer_row_text(&terminal, 2).find("bold").unwrap() as u16;
    assert!(ed.place_cursor_at_screen_pos(bold_col, 2));
    let cur = ed.composer.cursor();
    assert_eq!(&ed.composer.text()[cur..cur + 4], "bold");

    // Toggle to Source mode -> all lines reveal raw Markdown syntax & pill changes to `[Src]`
    ed.handle_edit_action(&Action::ToggleEditorMode);
    assert_eq!(ed.mode, EditorMode::Source);
    terminal
        .draw(|f| {
            hitmap.clear();
            cursor = ed.draw(f, f.area(), &theme, &mut hitmap);
        })
        .unwrap();
    assert!(buffer_row_text(&terminal, 0).contains("[Src]"));
    assert_eq!(buffer_row_text(&terminal, 1), "# Title Heading");
    assert_eq!(buffer_row_text(&terminal, 3), "- [ ] Pending task");
    assert_eq!(buffer_row_text(&terminal, 5), "- Bullet item");
    assert_eq!(buffer_row_text(&terminal, 7), "---");

    // Toggle again -> cycles back to Rendered (`[Render]`)
    ed.handle_edit_action(&Action::ToggleEditorMode);
    assert_eq!(ed.mode, EditorMode::Rendered);
}

#[test]
fn test_rendered_mode_active_line_stays_rendered_with_cjk_cursor_and_live_typing() {
    let md = [
        "# 제목 **강조** Title",
        "- [ ] 할일 **중요** item",
        "- 목록 항목",
    ]
    .join("\n");

    let mut ed = InlineNoteEditor::new("Notes/Wysiwyg.md", "Wysiwyg", &md, 0);
    assert_eq!(ed.mode, EditorMode::Rendered);

    let theme = Theme::obsidian_dark();
    let mut hitmap = HitMap::new();
    let mut terminal = Terminal::new(TestBackend::new(80, 12)).unwrap();
    let mut cursor = None;

    // 1. Entry cursor snaps past `# ` onto `'제'`, and line 1 stays rendered without `# ` or `**`
    terminal
        .draw(|f| {
            hitmap.clear();
            cursor = ed.draw(f, f.area(), &theme, &mut hitmap);
        })
        .unwrap();
    assert!(buffer_row_text(&terminal, 0).contains("[Render]"));
    assert_eq!(buffer_row_text(&terminal, 1), "제목 강조 Title");
    assert!(!buffer_row_text(&terminal, 1).contains('#'));
    assert!(!buffer_row_text(&terminal, 1).contains("**"));
    assert_eq!(cursor, Some((0, 1)));

    // 2. Place cursor on `'조'` inside `**강조**` -> display col = width("제목 ") + width("강") = 5 + 2 = 7
    let jo_byte = md.find('조').unwrap();
    ed.composer.set_cursor(jo_byte);
    terminal
        .draw(|f| {
            hitmap.clear();
            cursor = ed.draw(f, f.area(), &theme, &mut hitmap);
        })
        .unwrap();
    assert_eq!(buffer_row_text(&terminal, 1), "제목 강조 Title");
    assert_eq!(cursor, Some((7, 1)));

    // 3. Typing at the rendered cursor edits the underlying Markdown cleanly and stays rendered!
    ed.handle_edit_action(&Action::Input('!'));
    assert!(ed.composer.text().starts_with("# 제목 **강!조** Title"));
    terminal
        .draw(|f| {
            hitmap.clear();
            cursor = ed.draw(f, f.area(), &theme, &mut hitmap);
        })
        .unwrap();
    assert_eq!(buffer_row_text(&terminal, 1), "제목 강!조 Title");
    assert!(!buffer_row_text(&terminal, 1).contains("**"));
    // Cursor advances by 1 display col after '!' -> col 8
    assert_eq!(cursor, Some((8, 1)));

    // 4. Active task line stays rendered with `☐ ` and exact cursor right after synthetic prefix
    let line2_start = ed.composer.text().find("- [ ] ").unwrap();
    ed.composer.set_cursor(line2_start);
    terminal
        .draw(|f| {
            hitmap.clear();
            cursor = ed.draw(f, f.area(), &theme, &mut hitmap);
        })
        .unwrap();
    assert_eq!(buffer_row_text(&terminal, 2), "☐ 할일 중요 item");
    assert!(!buffer_row_text(&terminal, 2).contains("- [ ]"));
    assert_eq!(cursor, Some((2, 2)));
}

#[test]
fn test_rendered_mode_arrows_skip_hidden_delimiters_and_block_prefixes() {
    let md = "Hi **ab** xy\n## Heading\n- [ ] Task";
    let mut ed = InlineNoteEditor::new("Notes/Nav.md", "Nav", md, 0);
    assert_eq!(ed.mode, EditorMode::Rendered);

    let theme = Theme::obsidian_dark();
    let mut hitmap = HitMap::new();
    let mut terminal = Terminal::new(TestBackend::new(60, 10)).unwrap();

    let render_cursor = |ed: &mut InlineNoteEditor,
                         terminal: &mut Terminal<TestBackend>,
                         hitmap: &mut HitMap|
     -> (u16, u16) {
        let mut pos = None;
        terminal
            .draw(|f| {
                hitmap.clear();
                pos = ed.draw(f, f.area(), &theme, hitmap);
            })
            .unwrap();
        pos.unwrap()
    };

    // Line 1 renders as "Hi ab xy" (len 8). Every CursorRight press must advance x by +1!
    assert_eq!(render_cursor(&mut ed, &mut terminal, &mut hitmap), (0, 1));
    for expected_x in 1..=8u16 {
        ed.handle_edit_action(&Action::CursorRight);
        assert_eq!(
            render_cursor(&mut ed, &mut terminal, &mut hitmap),
            (expected_x, 1),
            "CursorRight must move visibly by +1 without stalling on hidden **"
        );
    }

    // One more CursorRight crosses onto line 2 ("## Heading") and snaps past `## ` onto 'H'!
    ed.handle_edit_action(&Action::CursorRight);
    assert_eq!(render_cursor(&mut ed, &mut terminal, &mut hitmap), (0, 2));
    assert_eq!(
        &ed.composer.text()[ed.composer.cursor()..ed.composer.cursor() + 7],
        "Heading"
    );

    // CursorLeft from start of "## Heading" content steps cleanly to end of line 1 ("Hi ab xy")!
    ed.handle_edit_action(&Action::CursorLeft);
    assert_eq!(render_cursor(&mut ed, &mut terminal, &mut hitmap), (8, 1));

    // Now walk backwards across line 1: every CursorLeft press must decrease x by -1!
    for expected_x in (0..8u16).rev() {
        ed.handle_edit_action(&Action::CursorLeft);
        assert_eq!(
            render_cursor(&mut ed, &mut terminal, &mut hitmap),
            (expected_x, 1),
            "CursorLeft must move visibly by -1 without stalling on hidden **"
        );
    }

    // CursorHome on "- [ ] Task" lands at start of visible content ("Task"), not before "- [ ] "
    ed.composer.set_cursor(md.len());
    ed.handle_edit_action(&Action::CursorHome);
    assert_eq!(&ed.composer.text()[ed.composer.cursor()..], "Task");
    assert_eq!(render_cursor(&mut ed, &mut terminal, &mut hitmap), (2, 3));
}

#[test]
fn test_rendered_mode_backspace_unwraps_prefixes_and_cleans_orphan_delimiters() {
    // 1. Backspace at content start unwraps `## `, `- [ ] `, `- `, `> ` in 1 keypress
    for (raw, expected) in [
        ("## Title", "Title"),
        ("- [ ] Task", "Task"),
        ("- [x] Done", "Done"),
        ("- Bullet", "Bullet"),
        ("> Quote", "Quote"),
    ] {
        let mut ed = InlineNoteEditor::new("Notes/Unwrap.md", "Unwrap", raw, 0);
        assert_eq!(ed.mode, EditorMode::Rendered);
        ed.handle_edit_action(&Action::CursorHome);
        assert_eq!(
            ed.handle_edit_action(&Action::Backspace),
            InlineEditEvent::TextChanged
        );
        assert_eq!(
            ed.composer.text(),
            expected,
            "Backspace at content start must unwrap prefix of `{raw}`"
        );
        assert_eq!(ed.composer.cursor(), 0);
        // Undo restores the unwrapped prefix cleanly in 1 step
        assert_eq!(
            ed.handle_edit_action(&Action::Undo),
            InlineEditEvent::TextChanged
        );
        assert_eq!(ed.composer.text(), raw);
    }

    // 2. Deleting the last char inside inline delimiters cleans up empty orphan pairs
    for (raw, open_len, expected) in [
        ("Hi **a**!", 2usize, "Hi !"),
        ("Hi ~~a~~!", 2, "Hi !"),
        ("Hi ==a==!", 2, "Hi !"),
        ("Hi `a`!", 1, "Hi !"),
        ("Hi [[a]]!", 2, "Hi !"),
    ] {
        let a_pos = raw.find('a').unwrap();
        let mut ed = InlineNoteEditor::new("Notes/Orphan.md", "Orphan", raw, 0);
        // Test Backspace from right after 'a'
        ed.composer.set_cursor(a_pos + 1);
        assert_eq!(
            ed.handle_edit_action(&Action::Backspace),
            InlineEditEvent::TextChanged
        );
        assert_eq!(
            ed.composer.text(),
            expected,
            "Backspace emptying `{raw}` must remove orphan delimiter pair"
        );
        assert_eq!(ed.composer.cursor(), a_pos - open_len);

        // Test Delete from right before 'a'
        let mut ed_del = InlineNoteEditor::new("Notes/OrphanDel.md", "OrphanDel", raw, 0);
        ed_del.composer.set_cursor(a_pos);
        assert_eq!(
            ed_del.handle_edit_action(&Action::Delete),
            InlineEditEvent::TextChanged
        );
        assert_eq!(
            ed_del.composer.text(),
            expected,
            "Delete emptying `{raw}` must remove orphan delimiter pair"
        );
    }
}
