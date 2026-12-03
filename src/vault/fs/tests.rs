use std::{collections::HashMap, fs, path::Path};

use chrono::{Local, NaiveDate};

use super::{
    links::wikilink_candidates_from_source,
    resolve::{encode_markdown_link_path, relative_markdown_path, same_file, PathBase},
    *,
};
use crate::config::VaultProfile;

#[test]
fn test_shortest_path_wikilink_resolution() {
    let paths = vec![
        "Architecture.md".to_string(),
        "Projects/Q4 Architecture RFC.md".to_string(),
        "Archive/Old/Q4 Architecture RFC.md".to_string(),
        "Daily Notes/2026-11-20.md".to_string(),
    ];
    let mut aliases = HashMap::new();
    aliases.insert(
        "Projects/Q4 Architecture RFC.md".to_string(),
        vec!["RFC-042".to_string()],
    );

    assert_eq!(
        resolve_wikilink_target("Q4 Architecture RFC", &paths, &aliases).as_deref(),
        Some("Projects/Q4 Architecture RFC.md")
    );
    assert_eq!(
        resolve_wikilink_target("rfc-042", &paths, &aliases).as_deref(),
        Some("Projects/Q4 Architecture RFC.md")
    );
    assert_eq!(
        resolve_wikilink_target("Archive/Old/Q4 Architecture RFC", &paths, &aliases).as_deref(),
        Some("Archive/Old/Q4 Architecture RFC.md")
    );
    assert_eq!(
        resolve_wikilink_target("Nonexistent Note", &paths, &aliases),
        None
    );
}

#[test]
fn test_surgical_task_toggle_and_trash() {
    let dir = tempfile::tempdir().unwrap();
    let note = dir.path().join("Tasks.md");
    fs::write(&note, "# Tasks\n\n- [ ] First task\n- [x] Second task\n").unwrap();

    assert!(toggle_task_at_line(&note, 3).unwrap());
    let content = fs::read_to_string(&note).unwrap();
    assert!(content.contains("- [x] First task"));
    assert!(content.contains("- [x] Second task"));

    assert!(!toggle_task_at_line(&note, 4).unwrap());
    let content2 = fs::read_to_string(&note).unwrap();
    assert!(content2.contains("- [ ] Second task"));

    let trashed = move_note_to_trash(dir.path(), "Tasks.md").unwrap();
    assert!(!note.exists());
    assert!(trashed.is_file());
}

#[test]
fn test_relative_markdown_path_and_encoding() {
    assert_eq!(
        relative_markdown_path("Incoming.md", "Archive/Review.md"),
        "Archive/Review.md"
    );
    assert_eq!(
        relative_markdown_path("Projects/Index.md", "Projects/Renamed Plan.md"),
        "Renamed Plan.md"
    );
    assert_eq!(
        relative_markdown_path("Projects/Sub/Index.md", "Projects/Other/Target.md"),
        "../Other/Target.md"
    );
    assert_eq!(
        relative_markdown_path("Projects/Sub/Index.md", "Root.md"),
        "../../Root.md"
    );
    assert_eq!(
        relative_markdown_path("Archive/Review.md", "Archive/Review.md"),
        "Review.md"
    );
    assert_eq!(
        encode_markdown_link_path("Archive/Falsify Plan (v2).md", false),
        "Archive/Falsify%20Plan%20%28v2%29.md"
    );
    assert_eq!(
        encode_markdown_link_path("Archive/Falsify Plan (v2).md", true),
        "Archive/Falsify Plan (v2).md"
    );
    assert_eq!(
        encode_markdown_link_path("../Projects/계획 초안.md", false),
        "../Projects/계획%20초안.md"
    );
}

#[test]
fn staged_attachment_resolution_reports_stage_and_rejects_escapes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("vault");
    fs::create_dir_all(root.join("n")).unwrap();
    fs::create_dir_all(root.join("Attachments")).unwrap();
    fs::create_dir_all(root.join("deep/x")).unwrap();
    fs::create_dir_all(root.join("my files")).unwrap();
    fs::write(tmp.path().join("outside.png"), b"escape").unwrap();

    fs::write(root.join("n/Note.md"), "# Note\n").unwrap();
    fs::write(root.join("n/local.png"), b"local").unwrap();
    fs::write(root.join("root.png"), b"root").unwrap();
    fs::write(root.join("Attachments/att.png"), b"att").unwrap();
    fs::write(root.join("deep/x/found.png"), b"found").unwrap();
    fs::write(root.join("my files/a b.png"), b"spaced").unwrap();

    let check = |target: &str, expected_rel: &str, expected_stage: PathBase| {
        let (path, stage) = resolve_attachment_staged(&root, "n/Note.md", target)
            .unwrap_or_else(|| panic!("expected resolution for {target:?}"));
        assert_eq!(stage, expected_stage, "wrong stage for {target:?}");
        assert!(
            same_file(&path, &root.join(expected_rel)),
            "wrong file for {target:?}: got {}",
            path.display()
        );
    };

    check("local.png", "n/local.png", PathBase::SourceFolder);
    check("./local.png", "n/local.png", PathBase::Explicit);
    check("../root.png", "root.png", PathBase::Explicit);
    check("root.png", "root.png", PathBase::VaultRoot);
    check("/root.png", "root.png", PathBase::Rooted);
    check("att.png", "Attachments/att.png", PathBase::AttachmentDir);
    check("found.png", "deep/x/found.png", PathBase::NameSearch);
    check(
        "../my%20files/a%20b.png",
        "my files/a b.png",
        PathBase::Explicit,
    );
    check(
        "<../my files/a b.png>",
        "my files/a b.png",
        PathBase::Explicit,
    );

    for rejected in ["../../outside.png", "https://x/y.png", "//h/y.png", ""] {
        assert_eq!(
            resolve_attachment_staged(&root, "n/Note.md", rejected),
            None,
            "expected None for {rejected:?}"
        );
    }
}

#[cfg(windows)]
#[test]
fn safe_vault_path_rejects_windows_drive_prefix() {
    use crate::models::CodedError;

    let root = Path::new(r"C:\vaults\main");
    for bad in [
        "C:evil.md",
        "C:obs-esc-test/esc.md",
        "D:/outside/note.md",
        r"D:outside\note.md",
        "sub/C:x.md",
        "note.md:stream",
    ] {
        let err = safe_vault_path(root, bad).expect_err(bad);
        let coded = err.downcast_ref::<CodedError>().expect("coded error");
        assert_eq!(coded.code, "invalid_argument", "{bad}");
    }
}

#[test]
fn safe_vault_path_keeps_valid_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for ok in ["a/b.md", "/a/b.md", r"a\b.md", "./a/./b.md", "한글/노트.md"] {
        let joined = safe_vault_path(root, ok).unwrap_or_else(|e| panic!("{ok}: {e}"));
        assert!(joined.starts_with(root), "{ok} -> {}", joined.display());
    }
    assert_eq!(
        safe_vault_path(root, "./a/./b.md").unwrap(),
        root.join("a").join("b.md")
    );
    assert!(safe_vault_path(root, "../x.md").is_err());
    assert!(safe_vault_path(root, "a/../../x.md").is_err());
    for invalid in ["", "/", "./", "../note.md"] {
        let err = safe_vault_path(root, invalid).unwrap_err();
        assert_eq!(
            err.downcast_ref::<crate::models::CodedError>()
                .unwrap()
                .code,
            "invalid_argument"
        );
    }
}

#[cfg(not(windows))]
#[test]
fn safe_vault_path_allows_colon_on_unix() {
    let root = Path::new("/vaults/main");
    let joined = safe_vault_path(root, "Standup 10:30.md").unwrap();
    assert_eq!(joined, root.join("Standup 10:30.md"));
}

fn obs09_vault(daily_json: Option<&str>) -> (tempfile::TempDir, VaultProfile) {
    let tmp = tempfile::tempdir().unwrap();
    if let Some(json) = daily_json {
        fs::create_dir_all(tmp.path().join(".obsidian")).unwrap();
        fs::write(tmp.path().join(".obsidian/daily-notes.json"), json).unwrap();
    }
    let vault = crate::vault::vault_from_dir(tmp.path(), Some("obs09"));
    (tmp, vault)
}

#[test]
fn note_creation_rejects_hidden_names_and_ignored_folders() {
    let (tmp, mut vault) = obs09_vault(None);
    for folder in [
        ".obsidian",
        ".git",
        ".trash",
        "nested/.hidden",
        "node_modules",
    ] {
        assert!(create_note(tmp.path(), "note", Some(folder), None, &[]).is_err());
        vault.daily_folder = Some(folder.into());
        assert!(ensure_daily_note(&vault, Some("today")).is_err());
    }
    assert!(create_note(tmp.path(), ".md", None, None, &[]).is_err());
    vault.daily_folder = Some(String::new());
    assert!(ensure_daily_note(&vault, Some("nested/")).is_err());
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
}

#[cfg(any(unix, windows))]
#[test]
fn linked_vault_paths_are_rejected_for_new_and_existing_daily_notes() {
    let (tmp, mut vault) = obs09_vault(None);
    let other = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("Journal");
    #[cfg(unix)]
    std::os::unix::fs::symlink(other.path(), &folder).unwrap();
    #[cfg(windows)]
    if let Err(e) = std::os::windows::fs::symlink_dir(other.path(), &folder) {
        if e.raw_os_error() == Some(1314) {
            return;
        }
        panic!("cannot create test link: {e}");
    }
    fs::write(other.path().join("today.md"), "original").unwrap();
    vault.daily_folder = Some("Journal".into());
    for name in ["today", "new"] {
        let err = ensure_daily_note(&vault, Some(name)).unwrap_err();
        assert_eq!(
            err.downcast_ref::<crate::models::CodedError>()
                .unwrap()
                .code,
            "invalid_argument"
        );
    }
    assert!(create_note(tmp.path(), "note", Some("Journal"), None, &[]).is_err());
    assert_eq!(fs::read_dir(other.path()).unwrap().count(), 1);
}

#[test]
fn obs09_moment_tokens() {
    let monday = NaiveDate::from_ymd_opt(2026, 11, 23).unwrap();
    let cases = [
        ("YYYY-MM-DD", "2026-11-23"),
        ("YYYY-MM-DD dddd", "2026-11-23 Monday"),
        ("YYYY-MMM-DD", "2026-Nov-23"),
        ("YYYY/MMMM/YYYY-MM-DD", "2026/November/2026-11-23"),
        ("YY.M.D", "26.11.23"),
        ("ddd Do MMM", "Mon 23rd Nov"),
        ("[Daily] YYYY-MM-DD", "Daily 2026-11-23"),
        ("[YYYY]", "YYYY"),
        ("dd d", "Mo 1"),
        ("DDDD DDD", "327 327"),
        ("[Q]Q GGGG-[W]WW W", "Q4 2026-W48 48"),
        ("100% YYYY", "100% 2026"),
        ("[open YYYY", "[open 2026"),
        ("YYYY년 M월 D일", "2026년 11월 23일"),
        ("", ""),
    ];
    for (fmt, expected) in cases {
        assert_eq!(format_moment_date(fmt, monday), expected, "{fmt}");
    }

    let march = NaiveDate::from_ymd_opt(2026, 3, 5).unwrap();
    assert_eq!(format_moment_date("M/D", march), "3/5");
    assert_eq!(format_moment_date("MM/DD", march), "03/05");
    assert_eq!(format_moment_date("DDDD", march), "064");
    assert_eq!(format_moment_date("Q", march), "1");
    // ISO week-year differs from the calendar year around New Year.
    let new_year = NaiveDate::from_ymd_opt(2027, 1, 1).unwrap();
    assert_eq!(format_moment_date("GGGG-[W]WW", new_year), "2026-W53");
    assert_eq!(
        format_moment_date("d dddd", NaiveDate::from_ymd_opt(2026, 11, 22).unwrap()),
        "0 Sunday"
    );

    for (day, expected) in [
        (1, "1st"),
        (2, "2nd"),
        (3, "3rd"),
        (4, "4th"),
        (11, "11th"),
        (12, "12th"),
        (13, "13th"),
        (21, "21st"),
        (22, "22nd"),
        (30, "30th"),
        (31, "31st"),
    ] {
        let date = NaiveDate::from_ymd_opt(2026, 10, day).unwrap();
        assert_eq!(format_moment_date("Do", date), expected);
    }

    // No input panics, whatever it contains.
    for junk in [
        "%",
        "%Y-%m-%d %!",
        "[[]]",
        "]",
        "[",
        "\\\\YYYY",
        "{}{:?}",
        "dddddddddd",
        "MMMMMMMMM",
        "한글 [메모] ✅",
        "\u{0}\t\n",
    ] {
        let _ = format_moment_date(junk, monday);
    }
    // A stray `%` is copied, never read as a strftime specifier.
    assert_eq!(format_moment_date("%Y-%m", monday), "%Y-%m");
}

#[test]
fn obs09_daily_folder_empty_means_root() {
    for folder in ["", "/", "  "] {
        let json = format!("{{\"folder\":\"{folder}\",\"format\":\"YYYY-MM-DD\"}}");
        let (tmp, vault) = obs09_vault(Some(&json));
        let (rel_path, abs_path, created) = ensure_daily_note(&vault, Some("2026-11-23")).unwrap();
        assert_eq!(rel_path, "2026-11-23.md", "folder {folder:?}");
        assert!(created);
        assert_eq!(abs_path, tmp.path().join("2026-11-23.md"));
        assert!(tmp.path().join("2026-11-23.md").is_file());
        assert!(!tmp.path().join("Daily Notes").exists());
    }
}

#[test]
fn obs09_daily_folder_absent_keeps_default() {
    for json in [
        None,
        Some("{\"format\":\"YYYY-MM-DD\"}"),
        Some("{}"),
        Some("not json"),
    ] {
        let (tmp, vault) = obs09_vault(json);
        let (rel_path, _, created) = ensure_daily_note(&vault, Some("2026-11-23")).unwrap();
        assert_eq!(rel_path, "Daily Notes/2026-11-23.md", "{json:?}");
        assert!(created);
        assert_eq!(
                fs::read_to_string(tmp.path().join("Daily Notes/2026-11-23.md")).unwrap(),
                "---\ncreated: 2026-11-23\ntags: [daily]\n---\n\n# 2026-11-23\n\n## Focus\n\n- [ ] Review priorities and notes\n\n## Notes\n\n"
            );
    }

    // A folder set on the vault profile still wins over daily-notes.json.
    let (_tmp, mut vault) = obs09_vault(Some("{\"folder\":\"\"}"));
    vault.daily_folder = Some("Journal".into());
    let (rel_path, _, _) = ensure_daily_note(&vault, Some("2026-11-23")).unwrap();
    assert_eq!(rel_path, "Journal/2026-11-23.md");
}

#[test]
fn obs09_daily_override_uses_vault_format() {
    let (_tmp, vault) = obs09_vault(Some("{\"format\":\"YYYY-MM-DD dddd\"}"));
    let (rel_path, _, _) = ensure_daily_note(&vault, Some("2026-11-23")).unwrap();
    assert_eq!(rel_path, "Daily Notes/2026-11-23 Monday.md");
    // The same day resolves to the same note again.
    let (again, _, created) = ensure_daily_note(&vault, Some(" 2026-11-23 ")).unwrap();
    assert_eq!(again, rel_path);
    assert!(!created);

    // Anything that is not a strict YYYY-MM-DD date is used as the file name as given.
    for verbatim in ["sprint-12", "2026-1-5", "2026-02-30", "20261123"] {
        let (rel_path, _, _) = ensure_daily_note(&vault, Some(verbatim)).unwrap();
        assert_eq!(rel_path, format!("Daily Notes/{verbatim}.md"));
    }

    // With no override the name is today's date in the vault format.
    let today = format_moment_date("YYYY-MM-DD dddd", Local::now().date_naive());
    let (rel_path, _, _) = ensure_daily_note(&vault, None).unwrap();
    // Tolerate a midnight rollover between the two clock reads.
    let after = format_moment_date("YYYY-MM-DD dddd", Local::now().date_naive());
    assert!(
        rel_path == format!("Daily Notes/{today}.md")
            || rel_path == format!("Daily Notes/{after}.md"),
        "{rel_path}"
    );
}

#[test]
fn obs09_nested_format_creates_folders_and_names_by_last_segment() {
    let (tmp, vault) = obs09_vault(Some(
        "{\"folder\":\"Journal\",\"format\":\"YYYY/MMMM/YYYY-MM-DD\"}",
    ));
    let (rel_path, abs_path, created) = ensure_daily_note(&vault, Some("2026-11-23")).unwrap();
    assert_eq!(rel_path, "Journal/2026/November/2026-11-23.md");
    assert!(created);
    assert!(abs_path.starts_with(tmp.path()));
    let body = fs::read_to_string(&abs_path).unwrap();
    assert!(body.starts_with("---\ncreated: 2026-11-23\n"), "{body}");
    assert!(body.contains("\n# 2026-11-23\n"), "{body}");

    // A format that yields nothing falls back to the ISO date instead of ".md".
    let (_tmp, vault) = obs09_vault(Some("{\"folder\":\"\",\"format\":\"[]\"}"));
    let (rel_path, _, _) = ensure_daily_note(&vault, Some("2026-11-23")).unwrap();
    assert_eq!(rel_path, "2026-11-23.md");
}

#[test]
fn obs09_format_output_still_goes_through_path_confinement() {
    let (tmp, vault) = obs09_vault(Some("{\"folder\":\"\",\"format\":\"[../]YYYY-MM-DD\"}"));
    assert!(ensure_daily_note(&vault, Some("2026-11-23")).is_err());
    assert!(!tmp.path().parent().unwrap().join("2026-11-23.md").exists());

    let (tmp, vault) = obs09_vault(Some(
        "{\"folder\":\"\",\"format\":\"YYYY-MM-DD [at] HH:mm\"}",
    ));
    let result = ensure_daily_note(&vault, Some("2026-11-23"));
    if cfg!(windows) {
        let err = result.unwrap_err();
        let coded = err.downcast_ref::<crate::models::CodedError>().unwrap();
        assert_eq!(coded.code, "invalid_argument");
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1); // only .obsidian
    } else {
        assert_eq!(result.unwrap().0, "2026-11-23 at HH:mm.md");
    }
}

#[test]
fn test_vault_link_index_matches_linear_resolvers() {
    let paths: Vec<String> = [
        "Root.md",
        "Projects/RFC.md",
        "Archive/Projects/RFC.md",
        "Projects/Local.md",
        "Other/Local.md",
        "Team/Guide.md",
        "Deep/Sub/Target.md",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let mut aliases = HashMap::new();
    aliases.insert(
        "Team/Guide.md".to_string(),
        vec!["Team Guide".to_string(), "SharedAlias".to_string()],
    );
    aliases.insert(
        "Root.md".to_string(),
        vec!["Home".to_string(), "SharedAlias".to_string()],
    );

    let index = VaultLinkIndex::build(&paths, &aliases);
    let sources = ["Root.md", "Projects/RFC.md", "Deep/Sub/Target.md"];
    let wikilinks = [
        "Root",
        "/Root",
        "/Projects/RFC",
        "./Local",
        "../Root",
        "Local",
        "Projects/RFC",
        "Archive/Projects/RFC",
        "Sub/Target",
        "Team Guide",
        "SharedAlias",
        "Home",
        "Missing",
        "diagram.png",
        "Root#Heading",
    ];
    for src in sources {
        for target in wikilinks {
            assert_eq!(
                index.wikilink_candidates(target, src),
                wikilink_candidates_from_source(target, src, &paths, &aliases),
                "candidates mismatch for src={src:?} target={target:?}"
            );
            assert_eq!(
                index.resolve_wikilink(target, src),
                resolve_wikilink_from_source(target, src, &paths, &aliases),
                "wikilink mismatch for src={src:?} target={target:?}"
            );
        }
        for md_target in [
            "Root.md",
            "/Projects/RFC.md",
            "./Local.md",
            "../Root.md",
            "Team/Guide",
            "Missing.md",
            "https://example.com",
        ] {
            assert_eq!(
                index.resolve_markdown_link(md_target, src),
                resolve_markdown_link_from_source(md_target, src, &paths),
                "markdown link mismatch for src={src:?} target={md_target:?}"
            );
        }
    }
}

#[test]
fn create_note_rejects_path_traversal_with_accurate_error_message() {
    use crate::models::CodedError;

    let tmp = tempfile::tempdir().unwrap();
    let err = create_note(tmp.path(), "../escape", None, None, &[])
        .expect_err("path traversal title must be rejected");
    let coded = err
        .downcast_ref::<CodedError>()
        .expect("error must be CodedError");
    assert_eq!(coded.code, "invalid_argument");
    assert!(
        coded.message.contains("path traversal"),
        "expected path traversal message, got: {:?}",
        coded.message
    );
    assert!(
        !coded.message.contains("cannot be empty"),
        "must not emit misleading empty-title error, got: {:?}",
        coded.message
    );
    assert!(!tmp.path().parent().unwrap().join("escape.md").exists());
}

fn append_under_heading(raw: &str, text: &str, heading: &str) -> anyhow::Result<String> {
    let dir = tempfile::tempdir().unwrap();
    let note = dir.path().join("Note.md");
    fs::write(&note, raw).unwrap();
    append_to_note_under_heading(&note, text, heading)?;
    Ok(fs::read_to_string(&note).unwrap())
}

fn coded_error_code(err: &anyhow::Error) -> Option<&'static str> {
    err.downcast_ref::<crate::models::CodedError>()
        .map(|c| c.code)
}

#[test]
fn append_to_note_under_heading_inserts_at_section_end_before_next_heading() {
    let raw = "---\ntags: [x]\n---\n# Title\n\n## Log\n\n- a\n- b\n\n## Next\n\nkeep\n";
    let expected = "---\ntags: [x]\n---\n# Title\n\n## Log\n\n- a\n- b\n- c\n\n## Next\n\nkeep\n";
    for heading in ["Log", "## Log", "  ## Log ", "log", "LOG"] {
        assert_eq!(
            append_under_heading(raw, "- c", heading).unwrap(),
            expected,
            "{heading}"
        );
    }
    // An empty section gets the text right under its heading, keeping the blank separator.
    assert_eq!(
        append_under_heading("## Log\n\n## Next\n", "x", "Log").unwrap(),
        "## Log\nx\n\n## Next\n"
    );
}

#[test]
fn append_to_note_under_heading_prefers_exact_case_match() {
    let raw = "## log\n\nlower\n\n## Log\n\nupper\n";
    assert_eq!(
        append_under_heading(raw, "new", "Log").unwrap(),
        "## log\n\nlower\n\n## Log\n\nupper\nnew\n"
    );
}

#[test]
fn append_to_note_under_heading_keeps_nested_subsections_inside() {
    let raw = "# Top\n## Log\n- a\n### Sub\n- s\n\n## Next\n- n\n";
    assert_eq!(
        append_under_heading(raw, "- b", "Log").unwrap(),
        "# Top\n## Log\n- a\n### Sub\n- s\n- b\n\n## Next\n- n\n"
    );
    // A higher-level heading also ends the section.
    let raw = "## Log\n- a\n# Part 2\n";
    assert_eq!(
        append_under_heading(raw, "- b", "Log").unwrap(),
        "## Log\n- a\n- b\n# Part 2\n"
    );
}

#[test]
fn append_to_note_under_heading_ignores_headings_in_code_fences() {
    let raw = "## Notes\n\n```md\n# Log\n```\n\n## Log\n- a\n";
    assert_eq!(
        append_under_heading(raw, "- b", "Log").unwrap(),
        "## Notes\n\n```md\n# Log\n```\n\n## Log\n- a\n- b\n"
    );
    let err = append_under_heading("```\n# Log\n```\n", "x", "Log").unwrap_err();
    assert_eq!(coded_error_code(&err), Some("not_found"));
}

#[test]
fn append_to_note_under_heading_appends_at_eof_for_last_section() {
    assert_eq!(
        append_under_heading("# T\n## Log\n- a\n", "- b\n- c", "Log").unwrap(),
        "# T\n## Log\n- a\n- b\n- c\n"
    );
    // No trailing newline: the text still starts on its own line.
    assert_eq!(
        append_under_heading("## Log\n- a", "- b", "Log").unwrap(),
        "## Log\n- a\n- b\n"
    );
}

#[test]
fn append_to_note_under_heading_preserves_crlf() {
    let raw = "## Log\r\n- a\r\n\r\n## Next\r\n";
    assert_eq!(
        append_under_heading(raw, "- b\n- c", "Log").unwrap(),
        "## Log\r\n- a\r\n- b\r\n- c\r\n\r\n## Next\r\n"
    );
}

#[test]
fn append_to_note_under_heading_reports_missing_or_empty_heading() {
    let raw = "## Log\n- a\n";
    let err = append_under_heading(raw, "x", "Missing").unwrap_err();
    assert_eq!(coded_error_code(&err), Some("not_found"));
    assert!(err.to_string().contains("Heading not found: 'Missing'"));
    let err = append_under_heading(raw, "x", " ## ").unwrap_err();
    assert_eq!(coded_error_code(&err), Some("invalid_argument"));
}
