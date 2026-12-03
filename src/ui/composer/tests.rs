use super::{
    media::{parse_editor_command, resolve_editor_program},
    *,
};

#[test]
fn editor_command_preserves_quoted_program_and_arguments() {
    let command = r#""C:\Program Files\Editor\editor.exe" --wait 'argument with spaces' """#;
    assert_eq!(
        parse_editor_command(command).unwrap(),
        [
            r"C:\Program Files\Editor\editor.exe",
            "--wait",
            "argument with spaces",
            ""
        ],
    );
    assert!(parse_editor_command(r#"editor "unfinished"#).is_err());
}

#[test]
fn editor_program_expands_leading_tilde() {
    let home = dirs::home_dir().expect("home dir available");
    assert_eq!(
        resolve_editor_program("~/bin/my-editor"),
        home.join("bin/my-editor")
    );
    assert_eq!(
        resolve_editor_program(r"~\bin\editor.exe"),
        home.join(r"bin\editor.exe")
    );
    assert_eq!(
        resolve_editor_program("nvim"),
        std::path::PathBuf::from("nvim")
    );
    assert_eq!(
        resolve_editor_program("/usr/bin/vim"),
        std::path::PathBuf::from("/usr/bin/vim")
    );
}

fn composer_with(text: &str) -> ComposerState {
    let mut composer = ComposerState::new();
    composer.insert_str(text);
    composer
}

#[test]
fn insert_and_backspace_utf8() {
    let mut composer = ComposerState::new();
    composer.insert_char('é');
    composer.insert_char('a');
    assert_eq!(composer.text(), "éa");
    composer.backspace();
    assert_eq!(composer.text(), "é");
    composer.backspace();
    assert_eq!(composer.text(), "");
    composer.backspace();
}

#[test]
fn cursor_moves_across_utf8_lines() {
    let mut composer = composer_with("ab\néα");
    assert_eq!(composer.cursor(), 7);
    composer.move_left(false);
    assert_eq!(composer.cursor(), 5);
    composer.move_home(false);
    assert_eq!(composer.cursor(), 3);
    composer.move_up(false);
    assert_eq!(composer.cursor(), 0);
    composer.move_end(false);
    assert_eq!(composer.cursor(), 2);
    composer.move_down(false);
    assert_eq!(composer.cursor(), 7);
}

#[test]
fn undo_redo_and_selection_work() {
    let mut composer = composer_with("hello");
    composer.select_all();
    assert_eq!(composer.selected_text(), Some("hello"));
    composer.insert_char('X');
    assert_eq!(composer.text(), "X");
    assert!(composer.undo());
    assert_eq!(composer.text(), "hello");
    assert!(composer.redo());
    assert_eq!(composer.text(), "X");
}

#[test]
fn stage_inline_image_makes_composer_non_empty() {
    let mut composer = ComposerState::new();
    assert!(composer.is_empty());
    let png = encode_rgba_to_png(2, 2, vec![255; 16]).unwrap();
    assert!(png.starts_with(b"\x89PNG"));
    let cid = composer.stage_inline_image(png, "image/png", Some("clip.png".into()));
    assert!(!composer.is_empty());
    assert_eq!(composer.pending_images.len(), 1);
    assert!(cid.contains("obsidian-cli"));
    assert_eq!(
        encode_rgba_to_png(0, 2, vec![]),
        Err("Clipboard has 0x0 image data".to_string())
    );

    let dir = tempfile::tempdir().unwrap();
    let (path, saved_bytes) =
        save_clipboard_rgba_to_temp_png(dir.path(), 1_732_000_000_123, 2, 2, vec![255; 16])
            .unwrap();
    assert_eq!(
        path.file_name().and_then(|n| n.to_str()),
        Some("obsidian-pasted-1732000000123.png")
    );
    assert!(path.is_file());
    assert_eq!(std::fs::read(&path).unwrap(), saved_bytes);
    assert!(saved_bytes.starts_with(b"\x89PNG"));
}

#[test]
fn text_layout_wrap_boundary_places_cursor_on_next_row() {
    let (lines, row, col) = text_layout("abcdeX", 5, 5);
    assert_eq!(lines, vec![(0, 5), (5, 6)]);
    assert_eq!((row, col), (1, 0));

    let (_, tab_row, tab_col) = text_layout("\ta", 10, 1);
    assert_eq!((tab_row, tab_col), (0, 4));

    let (win, ccol) = slice_display_window("0123456789ABCDEF", 16, 8);
    assert_eq!(win.len(), 7);
    assert!(ccol < 8);

    assert_eq!(
        parse_editor_command(r#""C:\Program Files\Sublime Text\subl.exe" -w"#).unwrap(),
        vec![r"C:\Program Files\Sublime Text\subl.exe", "-w"]
    );
}

fn loaded_composer(text: &str) -> ComposerState {
    let mut composer = ComposerState::new();
    composer.load_text(text);
    composer
}

#[test]
fn undo_redo_cursor_movement_and_branching() {
    let mut composer = loaded_composer("hello");
    composer.insert_char('!');

    // Cursor movement before undo/redo preserves the exact snapshot cursor convention.
    composer.move_doc_start(false);
    assert!(composer.undo());
    assert_eq!((composer.text(), composer.cursor()), ("hello", 5));

    composer.set_cursor(2);
    assert!(composer.redo());
    assert_eq!((composer.text(), composer.cursor()), ("hello!", 0));
    assert!(composer.undo());
    assert_eq!((composer.text(), composer.cursor()), ("hello", 2));

    // New edit after undo clears the redo branch.
    composer.move_doc_end(false);
    composer.insert_str("XY");
    assert!(!composer.redo());
    assert_eq!((composer.text(), composer.cursor()), ("helloXY", 7));
    assert!(composer.undo());
    assert_eq!((composer.text(), composer.cursor()), ("hello", 5));
    assert!(!composer.undo());
    assert!(composer.redo());
    assert_eq!((composer.text(), composer.cursor()), ("helloXY", 7));
}

#[test]
fn undo_redo_paste_clear_delete_and_replace_semantics() {
    let mut composer = loaded_composer("alpha beta gamma");

    // Multiline paste with CRLF normalization + word/char deletes
    composer.insert_str("\r\nline two\rline three");
    let after_paste = "alpha beta gamma\nline two\nline three";
    let cursor_after_paste = composer.cursor();

    composer.delete_word_backward();
    assert_eq!(composer.text(), "alpha beta gamma\nline two\nline ");
    assert!(composer.undo());
    assert_eq!(
        (composer.text(), composer.cursor()),
        (after_paste, cursor_after_paste)
    );
    assert!(composer.redo());

    composer.backspace();
    composer.move_home(false);
    composer.delete_forward();
    assert_eq!(composer.text(), "alpha beta gamma\nline two\nine");
    assert!(composer.undo() && composer.undo());
    assert_eq!(composer.text(), "alpha beta gamma\nline two\nline ");

    // Forward selection delete & backward selection replace
    composer.set_cursor(6);
    for _ in 0..4 {
        composer.move_right(true);
    }
    assert!(composer.delete_selection());
    assert_eq!(
        (composer.text(), composer.cursor()),
        ("alpha  gamma\nline two\nline ", 6)
    );
    assert!(composer.undo());
    assert_eq!(
        (composer.text(), composer.cursor()),
        ("alpha beta gamma\nline two\nline ", 10)
    );

    for _ in 0..4 {
        composer.move_left(true);
    }
    composer.insert_str("BETA");
    assert_eq!(
        (composer.text(), composer.cursor()),
        ("alpha BETA gamma\nline two\nline ", 10)
    );
    assert!(composer.undo());
    assert_eq!(
        (composer.text(), composer.cursor()),
        ("alpha beta gamma\nline two\nline ", 6)
    );
    assert!(composer.redo());

    // clear() removes entire text in one step and still records a step for image-only clears.
    composer.clear();
    assert_eq!((composer.text(), composer.cursor()), ("", 0));
    assert!(composer.undo());
    assert_eq!(
        (composer.text(), composer.cursor()),
        ("alpha BETA gamma\nline two\nline ", 10)
    );
    assert!(composer.redo());

    let png = encode_rgba_to_png(1, 1, vec![255; 4]).unwrap();
    composer.stage_inline_image(png, "image/png", Some("dot.png".into()));
    composer.clear();
    assert!(composer.pending_images.is_empty());
    assert!(composer.undo());
}

#[test]
fn undo_redo_utf8_korean_and_emoji_selection_replace() {
    let mut composer = loaded_composer("가나다🙂xyz");
    composer.set_cursor("가나다🙂x".len());
    for _ in 0..4 {
        composer.move_left(true);
    }
    assert_eq!(composer.selected_text(), Some("나다🙂x"));

    composer.insert_str("한🚀\n✨");
    let after_replace = "가한🚀\n✨yz";
    let expected_cursor = "가한🚀\n✨".len();
    assert_eq!(
        (composer.text(), composer.cursor()),
        (after_replace, expected_cursor)
    );
    assert!(composer.text().is_char_boundary(composer.cursor()));

    assert!(composer.undo());
    assert_eq!(
        (composer.text(), composer.cursor()),
        ("가나다🙂xyz", "가".len())
    );
    assert!(composer.redo());
    assert_eq!(
        (composer.text(), composer.cursor()),
        (after_replace, expected_cursor)
    );

    // Forward selection over emoji + newline + single-char UTF-8 replacement
    composer.set_cursor("가한".len());
    for _ in 0..3 {
        composer.move_right(true);
    }
    let cursor_before_char = composer.cursor();
    composer.insert_char('é');
    assert_eq!(
        (composer.text(), composer.cursor()),
        ("가한éyz", "가한é".len())
    );
    assert!(composer.undo());
    assert_eq!(
        (composer.text(), composer.cursor()),
        (after_replace, cursor_before_char)
    );
}

#[test]
fn undo_200_step_limit_and_256kib_delta_owned_bytes() {
    let base_len = 256 * 1024;
    let base = "a".repeat(base_len);
    let mut composer = ComposerState::new();
    composer.load_text_cursor_start(&base);

    // Newlines never coalesce, so each insert stays its own undo entry.
    for _ in 0..MAX_UNDO {
        composer.insert_char('\n');
    }

    let owned_text_bytes: usize = composer
        .undo
        .iter()
        .map(|d| d.removed.len() + d.inserted.len())
        .sum();
    assert_eq!(composer.undo.len(), MAX_UNDO);
    assert_eq!(owned_text_bytes, MAX_UNDO);

    let after_200 = composer.text().to_string();
    for step in (0..MAX_UNDO).rev() {
        assert!(composer.undo());
        assert_eq!(composer.cursor(), step);
    }
    assert!(!composer.undo());
    assert_eq!((composer.text(), composer.cursor()), (base.as_str(), 0));

    for step in 1..=MAX_UNDO {
        assert!(composer.redo());
        assert_eq!(composer.cursor(), step);
    }
    assert!(!composer.redo());
    assert_eq!(
        (composer.text(), composer.cursor()),
        (after_200.as_str(), MAX_UNDO)
    );

    let extra = 25;
    for _ in 0..extra {
        composer.insert_char('\n');
    }
    assert_eq!(composer.undo.len(), MAX_UNDO);
    let mut undone = 0;
    while composer.undo() {
        undone += 1;
    }
    assert_eq!(undone, MAX_UNDO);
    assert_eq!(
        (composer.text().len(), composer.cursor()),
        (base_len + extra, extra)
    );
    assert!(composer.text().ends_with(&base));
}

fn type_chars(composer: &mut ComposerState, text: &str) {
    for ch in text.chars() {
        composer.insert_char(ch);
    }
}

#[test]
fn undo_coalesces_typed_words() {
    let mut composer = ComposerState::new();
    type_chars(&mut composer, "hello world");
    assert_eq!(composer.undo.len(), 2);
    assert!(composer.undo());
    assert_eq!((composer.text(), composer.cursor()), ("hello ", 6));
    assert!(composer.undo());
    assert_eq!((composer.text(), composer.cursor()), ("", 0));
    assert!(!composer.undo());
    assert!(composer.redo() && composer.redo());
    assert_eq!((composer.text(), composer.cursor()), ("hello world", 11));

    // Korean words coalesce the same way.
    let mut composer = ComposerState::new();
    type_chars(&mut composer, "한글 메모");
    assert!(composer.undo());
    assert_eq!(composer.text(), "한글 ");
}

#[test]
fn undo_coalesces_backspaces_within_a_word() {
    let mut composer = loaded_composer("hello world");
    for _ in 0..5 {
        composer.backspace();
    }
    assert_eq!(composer.text(), "hello ");
    assert!(composer.undo());
    assert_eq!((composer.text(), composer.cursor()), ("hello world", 11));
    assert!(!composer.undo());

    for _ in 0..11 {
        composer.backspace();
    }
    assert_eq!(composer.text(), "");
    assert!(composer.undo());
    assert_eq!(composer.text(), "hello");
    assert!(composer.undo());
    assert_eq!(composer.text(), "hello world");
}

#[test]
fn undo_keeps_newlines_pastes_and_cursor_moves_separate() {
    let mut composer = ComposerState::new();
    type_chars(&mut composer, "ab");
    composer.newline();
    type_chars(&mut composer, "cd");
    assert!(composer.undo());
    assert_eq!(composer.text(), "ab\n");
    assert!(composer.undo());
    assert_eq!(composer.text(), "ab");

    // A paste, and typing right after it, are separate steps.
    composer.insert_str("XY");
    composer.insert_char('z');
    assert!(composer.undo());
    assert_eq!(composer.text(), "abXY");
    assert!(composer.undo());
    assert_eq!(composer.text(), "ab");

    // Moving the cursor away and back starts a new step.
    let mut moved = ComposerState::new();
    type_chars(&mut moved, "ab");
    moved.move_left(false);
    moved.move_right(false);
    moved.insert_char('c');
    assert!(moved.undo());
    assert_eq!(moved.text(), "ab");

    // Typing over a selection is its own step.
    composer.select_all();
    composer.insert_char('Q');
    composer.insert_char('R');
    assert!(composer.undo());
    assert_eq!(composer.text(), "Q");
    assert!(composer.undo());
    assert_eq!(composer.text(), "ab");
}
