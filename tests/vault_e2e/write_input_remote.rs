//! 0.8.0 contracts: text from files and stdin, `write_note` / `PUT` with a `.trash` backup,
//! frontmatter warnings, vault-relative remote paths, `vaults add --no-activate` and
//! `init --minimal`.

use std::{
    fs,
    io::Write,
    path::Path,
    process::{Output, Stdio},
    sync::Arc,
};

use axum::http::StatusCode;
use obsidian_cli::{
    config::AppConfig,
    serve::{build_router_with_policy, McpHttpOptions, ServePolicy, ServeState},
    storage::Storage,
    vault::vault_from_dir,
};
use serde_json::{json, Value};

use crate::common::*;

fn cli_with_stdin(test_root: &Path, vault: &Path, args: &[&str], stdin: &str) -> Output {
    let mut child = isolated_cli(test_root, vault)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn assert_ok(out: &Output) {
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The API router of `serve` on `root`, keyless, with an index of its own.
struct Served {
    base: String,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Served {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve(root: &Path, mcp: McpHttpOptions) -> Served {
    let vault = vault_from_dir(root, Some("RemoteVault"));
    let mut cfg = AppConfig::default();
    cfg.upsert_vault(vault.clone(), true);
    let state = Arc::new(ServeState {
        cfg,
        default_vault: vault,
        storage: Storage::open_in_memory().unwrap(),
        token: None,
    });
    let policy = ServePolicy {
        mcp,
        ..ServePolicy::default()
    };
    let app = build_router_with_policy(state, policy);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Served { base, task }
}

/// Calls a tool on `POST /mcp` and returns the JSON-RPC result.
async fn mcp_http(base: &str, name: &str, arguments: Value) -> Value {
    let reply: Value = reqwest::Client::new()
        .post(format!("{base}/mcp"))
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    reply["result"].clone()
}

#[test]
fn cli_reads_note_text_from_files_and_stdin() {
    let tmp = tempfile::tempdir().unwrap();
    let vault = tmp.path().join("vault");
    fs::create_dir(&vault).unwrap();
    fs::write(vault.join("Log.md"), "# Log\n\nold line\n").unwrap();
    let body_file = tmp.path().join("body.md");
    fs::write(&body_file, "\u{feff}--from a file\n").unwrap();
    let cli = || isolated_cli(tmp.path(), &vault);
    let log = || fs::read_to_string(vault.join("Log.md")).unwrap();

    // create: `--content -` reads stdin, --content-file a file without its BOM.
    let piped = ["notes", "create", "Piped", "--content", "-"];
    assert_ok(&cli_with_stdin(tmp.path(), &vault, &piped, "piped body\n"));
    assert!(fs::read_to_string(vault.join("Piped.md"))
        .unwrap()
        .contains("piped body\n"));
    let filed = cli()
        .args(["notes", "create", "Filed", "--content-file"])
        .arg(&body_file)
        .output()
        .unwrap();
    assert_ok(&filed);
    let filed = fs::read_to_string(vault.join("Filed.md")).unwrap();
    assert!(
        filed.contains("--from a file\n") && !filed.contains('\u{feff}'),
        "{filed:?}"
    );
    let both = cli()
        .args([
            "notes",
            "create",
            "Both",
            "--content",
            "x",
            "--content-file",
        ])
        .arg(&body_file)
        .output()
        .unwrap();
    assert_eq!(both.status.code(), Some(2));
    assert!(!vault.join("Both.md").exists());

    // append: the positional text or --text-file, exactly one of them.
    let append = ["notes", "append", "Log", "--text-file", "-"];
    assert_ok(&cli_with_stdin(tmp.path(), &vault, &append, "piped line\n"));
    assert_eq!(log(), "# Log\n\nold line\npiped line\n");
    for args in [
        &["notes", "append", "Log"][..],
        &["notes", "append", "Log", "text", "--text-file", "-"][..],
    ] {
        let out = cli().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }

    // replace: stdin feeds one of --find-file and --replace-file; an empty --replace deletes.
    let both_stdin = [
        "notes",
        "replace",
        "Log",
        "--find-file",
        "-",
        "--replace-file",
        "-",
    ];
    let out = cli_with_stdin(tmp.path(), &vault, &both_stdin, "old line\n");
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot both read stdin"));
    assert_eq!(log(), "# Log\n\nold line\npiped line\n");
    let delete = [
        "notes",
        "replace",
        "Log",
        "--find-file",
        "-",
        "--replace",
        "",
    ];
    assert_ok(&cli_with_stdin(tmp.path(), &vault, &delete, "old line\n"));
    assert_eq!(log(), "# Log\n\npiped line\n");

    // daily: --append-file - reads stdin.
    let daily = [
        "--json",
        "daily",
        "--date",
        "2026-11-23",
        "--append-file",
        "-",
    ];
    let out = cli_with_stdin(tmp.path(), &vault, &daily, "- [ ] from stdin\n");
    assert_ok(&out);
    let receipt: Value = serde_json::from_slice(&out.stdout).unwrap();
    let note = fs::read_to_string(vault.join(receipt["rel_path"].as_str().unwrap())).unwrap();
    assert!(note.ends_with("- [ ] from stdin\n"), "{note}");
}

#[test]
fn mcp_write_note_backs_up_the_old_content_and_checks_mtime() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("vault");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("Plan.md"), "# Plan\nv1\n").unwrap();
    let server = plan_mcp_server(&root);
    let plan = || fs::read_to_string(root.join("Plan.md")).unwrap();
    let conflict = |tool: &str, args: Value| {
        let err = server.dispatch_tool(tool, &args).unwrap_err();
        assert!(
            err.to_string().contains("changed since it was read"),
            "{tool}: {err}"
        );
    };

    // Replacing needs overwrite: true and an existing note.
    for args in [
        json!({ "note": "Plan", "content": "x" }),
        json!({ "note": "Plan", "content": "x", "overwrite": false }),
        json!({ "note": "Missing", "content": "x", "overwrite": true }),
    ] {
        assert!(server.dispatch_tool("write_note", &args).is_err(), "{args}");
    }
    assert!(!root.join("Missing.md").exists());

    // A stale if_mtime writes nothing, not even a backup.
    let read = server
        .dispatch_tool("read_note", &json!({ "note": "Plan" }))
        .unwrap();
    let mut mtime = read["mtime_ms"].as_i64().unwrap();
    conflict(
        "write_note",
        json!({ "note": "Plan", "content": "x", "overwrite": true, "if_mtime": mtime - 1 }),
    );
    assert_eq!(plan(), "# Plan\nv1\n");
    assert!(!root.join(".trash").exists());

    // Each replace keeps the previous bytes in a .trash file of its own, also within a second.
    for next in ["# Plan\nv2\n", "# Plan\nv3\n", "# Plan\nfinal wombat\n"] {
        let args = json!({ "note": "Plan", "content": next, "overwrite": true, "if_mtime": mtime });
        let out = server.dispatch_tool("write_note", &args).unwrap();
        assert_eq!(out["rel_path"], "Plan.md");
        assert!(
            out["backup_path"]
                .as_str()
                .unwrap()
                .starts_with(".trash/Plan"),
            "{out}"
        );
        assert_eq!(plan(), next);
        mtime = out["mtime_ms"].as_i64().unwrap();
    }
    let mut backups: Vec<String> = fs::read_dir(root.join(".trash"))
        .unwrap()
        .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect();
    backups.sort();
    assert_eq!(backups, ["# Plan\nv1\n", "# Plan\nv2\n", "# Plan\nv3\n"]);
    let hits = server
        .dispatch_tool("search_notes", &json!({ "query": "wombat" }))
        .unwrap();
    assert!(hits["results"].to_string().contains("Plan.md"), "{hits}");

    // replace_note_text and update_frontmatter check the same if_mtime.
    conflict(
        "replace_note_text",
        json!({ "note": "Plan", "find": "wombat", "replace": "koala", "if_mtime": mtime - 1 }),
    );
    conflict(
        "update_frontmatter",
        json!({ "note": "Plan", "properties": { "status": "done" }, "if_mtime": mtime - 1 }),
    );
    assert_eq!(plan(), "# Plan\nfinal wombat\n");
    let args = json!({ "note": "Plan", "find": "wombat", "replace": "koala", "if_mtime": mtime });
    server.dispatch_tool("replace_note_text", &args).unwrap();
    assert_eq!(plan(), "# Plan\nfinal koala\n");

    // Over JSON-RPC, overwrite: true is the only approval asked for.
    let reply = server
        .handle_rpc(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "write_note",
                "arguments": { "note": "Plan", "content": "# Plan\nrpc\n", "overwrite": true }
            }
        }))
        .unwrap();
    assert_ne!(reply["result"]["isError"], json!(true), "{reply}");
    assert_eq!(plan(), "# Plan\nrpc\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn http_put_replaces_an_existing_note_after_a_backup() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("vault");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("Plan.md"), "# Plan\nv1\n").unwrap();
    fs::write(root.join("append.md"), "# Append\n").unwrap();
    let served = serve(&root, McpHttpOptions::default()).await;
    let client = reqwest::Client::new();
    let put = |path: &str, body: Value| {
        client
            .put(format!("{}/api/v1/notes/{path}", served.base))
            .json(&body)
            .send()
    };

    let no_flag = put("Plan.md", json!({ "content": "x" })).await.unwrap();
    assert_eq!(no_flag.status(), StatusCode::BAD_REQUEST);
    let missing = put("Missing.md", json!({ "content": "x", "overwrite": true }))
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert!(!root.join("Missing.md").exists());

    let read: Value = client
        .get(format!("{}/api/v1/notes/Plan.md", served.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mtime = read["note"]["summary"]["mtime_ms"].as_i64().unwrap();
    let stale = put(
        "Plan.md",
        json!({ "content": "x", "overwrite": true, "if_mtime": mtime - 1 }),
    )
    .await
    .unwrap();
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    assert_eq!(
        fs::read_to_string(root.join("Plan.md")).unwrap(),
        "# Plan\nv1\n"
    );
    assert!(!root.join(".trash").exists());

    let body = json!({ "content": "# Plan\nv2\n", "overwrite": true, "if_mtime": mtime });
    let done = put("Plan.md", body).await.unwrap();
    assert_eq!(done.status(), StatusCode::OK);
    let done: Value = done.json().await.unwrap();
    assert_eq!(
        fs::read_to_string(root.join("Plan.md")).unwrap(),
        "# Plan\nv2\n"
    );
    let backup = root.join(done["backup_path"].as_str().unwrap());
    assert_eq!(fs::read_to_string(backup).unwrap(), "# Plan\nv1\n");

    // POST /api/v1/notes/append appends; PUT on the same path writes the note `append.md`.
    let body = json!({ "content": "# Append\nnew\n", "overwrite": true });
    assert_eq!(put("append", body).await.unwrap().status(), StatusCode::OK);
    assert_eq!(
        fs::read_to_string(root.join("append.md")).unwrap(),
        "# Append\nnew\n"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn broken_frontmatter_is_one_warning_on_every_read_path() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("vault");
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("Broken.md"),
        "---\ntitle: [unclosed\n---\n# Broken\n\nbody\n",
    )
    .unwrap();
    let one_yaml_warning = |warnings: &Value| {
        warnings.as_array().is_some_and(|list| {
            list.len() == 1
                && list[0]
                    .as_str()
                    .is_some_and(|w| w.starts_with("Frontmatter YAML is invalid near line"))
        })
    };

    // stdio MCP: compact, full and projected reads, in text and structured content alike.
    let server = plan_mcp_server(&root);
    for arguments in [
        json!({ "note": "Broken" }),
        json!({ "note": "Broken", "compact": false }),
        json!({ "note": "Broken", "fields": ["title"] }),
    ] {
        let reply = server
            .handle_rpc(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": "read_note", "arguments": arguments }
            }))
            .unwrap();
        let result = &reply["result"];
        assert!(
            one_yaml_warning(&result["structuredContent"]["warnings"]),
            "{result}"
        );
        let text: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text["warnings"], result["structuredContent"]["warnings"]);
    }

    // HTTP: POST /mcp and the REST read.
    let served = serve(&root, McpHttpOptions::default()).await;
    let result = mcp_http(
        &served.base,
        "read_note",
        json!({ "note": "Broken", "compact": false }),
    )
    .await;
    assert!(
        one_yaml_warning(&result["structuredContent"]["warnings"]),
        "{result}"
    );
    let rest: Value = reqwest::get(format!("{}/api/v1/notes/Broken.md", served.base))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(one_yaml_warning(&rest["warnings"]), "{rest}");

    // doctor lists the note.
    let out = isolated_cli(tmp.path(), &root)
        .args(["--json", "doctor"])
        .output()
        .unwrap();
    assert_ok(&out);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        report["frontmatter_errors"][0]["rel_path"], "Broken.md",
        "{report}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_reads_name_files_relative_to_the_vault() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("vault");
    seed_vault(&root);
    fs::write(
        root.join("Daily Notes/2026-11-23.md"),
        "# Day\n\n![[diagram.png]]\n",
    )
    .unwrap();
    // The temp folder's name only shows up inside an absolute path.
    let marker = tmp
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let options = McpHttpOptions {
        allow_write: true,
        ..McpHttpOptions::default()
    };
    let served = serve(&root, options).await;
    let rfc = "Q4 Architecture RFC";

    let full = mcp_http(
        &served.base,
        "read_note",
        json!({ "note": rfc, "compact": false }),
    )
    .await;
    let projected = mcp_http(
        &served.base,
        "read_note",
        json!({ "note": rfc, "fields": ["images"] }),
    )
    .await;
    for result in [&full, &projected] {
        let image = &result["structuredContent"]["images"][0];
        assert_eq!(image["abs_path"], "Attachments/diagram.png", "{result}");
    }
    let client = reqwest::Client::new();
    let rest: Value = client
        .get(format!(
            "{}/api/v1/notes/Projects/Q4%20Architecture%20RFC.md",
            served.base
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let daily: Value = client
        .post(format!("{}/api/v1/daily", served.base))
        .json(&json!({ "date": "2026-11-23" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    for payload in [&rest, &daily] {
        let image = &payload["note"]["images"][0];
        assert_eq!(image["abs_path"], "Attachments/diagram.png", "{payload}");
    }
    let deleted = mcp_http(
        &served.base,
        "delete_note",
        json!({ "note": "Orphan Note", "confirm": true }),
    )
    .await;
    assert_eq!(
        deleted["structuredContent"]["trash_path"],
        ".trash/Orphan Note.md"
    );
    for payload in [&full, &projected, &rest, &daily, &deleted] {
        assert!(
            !payload.to_string().contains(&marker),
            "absolute path in {payload}"
        );
    }

    // A local client keeps the absolute path it can open.
    let local = plan_mcp_server(&root)
        .dispatch_tool("read_note", &json!({ "note": rfc, "compact": false }))
        .unwrap();
    assert!(Path::new(local["images"][0]["abs_path"].as_str().unwrap()).is_absolute());
}

#[test]
fn vaults_add_no_activate_keeps_the_vault_in_use_and_init_minimal_writes_one_note() {
    let tmp = tempfile::tempdir().unwrap();
    let dirs: Vec<_> = ["First", "Second", "Third"]
        .into_iter()
        .map(|name| {
            let dir = tmp.path().join(name);
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("a.md"), "# a\n").unwrap();
            dir
        })
        .collect();
    let cli = || {
        let mut command = isolated_cli_base(tmp.path());
        command.env_remove("OBSIDIAN_VAULT");
        command
    };
    let added_active = |dir: &Path, extra: &[&str]| {
        let out = cli()
            .args(["--json", "vaults", "add"])
            .arg(dir)
            .args(extra)
            .output()
            .unwrap();
        assert_ok(&out);
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["active"] == true
    };

    // With no vault to keep, the first one is in use even with --no-activate.
    assert!(added_active(&dirs[0], &["--no-activate"]));
    // A plain add switches and says so.
    let out = cli()
        .args(["vaults", "add"])
        .arg(&dirs[1])
        .output()
        .unwrap();
    assert_ok(&out);
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .contains("Active vault is now 'Second'. Pass --no-activate"),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(!added_active(&dirs[2], &["--no-activate"]));
    let out = cli().args(["--json", "vaults", "list"]).output().unwrap();
    assert_ok(&out);
    let listed: Value = serde_json::from_slice(&out.stdout).unwrap();
    let active: Vec<&str> = listed
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["active"] == true)
        .map(|v| v["name"].as_str().unwrap())
        .collect();
    assert_eq!(active, ["Second"]);

    // init --minimal writes one note and keeps existing files.
    let fresh = tmp.path().join("Fresh");
    assert_ok(
        &cli()
            .args(["init", "--minimal"])
            .arg(&fresh)
            .output()
            .unwrap(),
    );
    let mut entries: Vec<String> = fs::read_dir(&fresh)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    assert_eq!(entries, [".obsidian", "Welcome.md"]);
    fs::write(fresh.join("Welcome.md"), "mine\n").unwrap();
    assert_ok(
        &cli()
            .args(["init", "--minimal"])
            .arg(&fresh)
            .output()
            .unwrap(),
    );
    assert_eq!(
        fs::read_to_string(fresh.join("Welcome.md")).unwrap(),
        "mine\n"
    );
}
