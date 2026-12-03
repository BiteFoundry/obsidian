//! Cross-process write serialization: concurrent CLI, MCP, and HTTP writers lose no update.

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Output, Stdio},
};

use serde_json::{json, Value};

use crate::common::{isolated_cli, seed_vault};

/// Seeded vault with an empty `Race.md`, indexed once so racing processes share a database.
fn race_vault() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let vault = tmp.path().join("vault");
    seed_vault(&vault);
    fs::write(vault.join("Race.md"), "# Race\n").unwrap();
    let out = isolated_cli(tmp.path(), &vault)
        .arg("reindex")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    (tmp, vault)
}

fn spawn_piped(command: &mut std::process::Command) -> Child {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn wait_all_succeeded(children: Vec<Child>) -> Vec<Output> {
    let outputs: Vec<Output> = children
        .into_iter()
        .map(|child| child.wait_with_output().unwrap())
        .collect();
    for out in &outputs {
        assert!(
            out.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    outputs
}

fn line_count(body: &str, line: &str) -> usize {
    body.lines().filter(|l| l.trim_end() == line).count()
}

#[test]
fn cli_append_20_way_lands_every_line() {
    let (tmp, vault) = race_vault();
    let children = (1..=20)
        .map(|i| {
            spawn_piped(isolated_cli(tmp.path(), &vault).args([
                "notes",
                "append",
                "Race",
                &format!("Race line-{i}"),
            ]))
        })
        .collect();
    wait_all_succeeded(children);
    let body = fs::read_to_string(vault.join("Race.md")).unwrap();
    for i in 1..=20 {
        assert_eq!(line_count(&body, &format!("Race line-{i}")), 1, "{body}");
    }
}

#[test]
fn daily_append_10_way_from_missing_note() {
    let (tmp, vault) = race_vault();
    let children = (1..=10)
        .map(|i| {
            spawn_piped(isolated_cli(tmp.path(), &vault).args([
                "daily",
                "--date",
                "2031-01-01",
                "--append",
                &format!("d-{i}"),
            ]))
        })
        .collect();
    wait_all_succeeded(children);
    let body = fs::read_to_string(vault.join("Daily Notes/2031-01-01.md")).unwrap();
    assert_eq!(line_count(&body, "## Focus"), 1, "{body}");
    for i in 1..=10 {
        assert_eq!(line_count(&body, &format!("d-{i}")), 1, "{body}");
    }
}

#[test]
fn mcp_10_processes_append_10_way() {
    let (tmp, vault) = race_vault();
    let children = (1..=10)
        .map(|i| {
            let mut child = spawn_piped(isolated_cli(tmp.path(), &vault).arg("mcp"));
            let mut stdin = child.stdin.take().unwrap();
            for msg in [
                json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                    "protocolVersion": "2025-06-18", "capabilities": {},
                    "clientInfo": {"name": "race", "version": "0"}}}),
                json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
                json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
                    "name": "append_note", "arguments": {"note": "Race", "text": format!("m-{i}")}}}),
            ] {
                writeln!(stdin, "{msg}").unwrap();
            }
            child
        })
        .collect();
    for out in wait_all_succeeded(children) {
        let stdout = String::from_utf8_lossy(&out.stdout);
        let call = stdout
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|msg| msg["id"] == 2)
            .unwrap_or_else(|| panic!("no tools/call response: {stdout}"));
        assert_eq!(call["result"]["isError"], false, "{call}");
    }
    let body = fs::read_to_string(vault.join("Race.md")).unwrap();
    for i in 1..=10 {
        assert_eq!(line_count(&body, &format!("m-{i}")), 1, "{body}");
    }
}

struct ServeProcess {
    child: Child,
    base: String,
}

impl Drop for ServeProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spawn_serve(test_root: &Path, vault: &Path) -> ServeProcess {
    let mut child = isolated_cli(test_root, vault)
        .args(["serve", "--port", "0", "--allow-keyless"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let base = loop {
        let line = lines
            .next()
            .expect("serve exited before listening")
            .unwrap();
        if let Some(rest) = line.split("listening on ").nth(1) {
            break rest.split_whitespace().next().unwrap().to_string();
        }
    };
    std::thread::spawn(move || lines.for_each(drop));
    ServeProcess { child, base }
}

async fn post_all(client: &reqwest::Client, url: &str, bodies: Vec<Value>) -> Vec<(u16, Value)> {
    let handles: Vec<_> = bodies
        .into_iter()
        .map(|body| {
            let request = client.post(url).json(&body);
            tokio::spawn(async move {
                let resp = request.send().await.unwrap();
                let status = resp.status().as_u16();
                (status, resp.json::<Value>().await.unwrap_or(Value::Null))
            })
        })
        .collect();
    let mut results = Vec::new();
    for handle in handles {
        results.push(handle.await.unwrap());
    }
    results
}

async fn get_json(client: &reqwest::Client, url: &str) -> Value {
    client.get(url).send().await.unwrap().json().await.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn http_create_and_20_way_append_and_daily_and_toggle() {
    let (tmp, vault) = race_vault();
    let serve = spawn_serve(tmp.path(), &vault);
    let api = |path: &str| format!("{}/api/v1/{path}", serve.base);
    let client = reqwest::Client::new();
    let all_ok = |results: &[(u16, Value)], status: u16| {
        assert!(results.iter().all(|(s, _)| *s == status), "{results:?}");
    };

    // Create, then 20 concurrent appends: every line lands on disk and in the index.
    let created = post_all(&client, &api("notes"), vec![json!({"title": "HttpRace"})]).await;
    all_ok(&created, 201);
    let appends = (1..=20)
        .map(|i| json!({"note": "HttpRace", "text": format!("- [ ] h-{i}")}))
        .collect();
    all_ok(&post_all(&client, &api("notes/append"), appends).await, 200);
    let body = fs::read_to_string(vault.join("HttpRace.md")).unwrap();
    for i in 1..=20 {
        assert_eq!(line_count(&body, &format!("- [ ] h-{i}")), 1, "{body}");
    }
    let open = get_json(&client, &api("tasks?note=HttpRace&status=open")).await;
    assert_eq!(open["count"], 20, "{open}");

    // 20 concurrent daily appends starting from a missing note: one template, every line.
    let dailies = (1..=20)
        .map(|i| json!({"date": "2031-02-02", "append": format!("d-{i}")}))
        .collect();
    all_ok(&post_all(&client, &api("daily"), dailies).await, 200);
    let daily = fs::read_to_string(vault.join("Daily Notes/2031-02-02.md")).unwrap();
    assert_eq!(line_count(&daily, "## Focus"), 1, "{daily}");
    for i in 1..=20 {
        assert_eq!(line_count(&daily, &format!("d-{i}")), 1, "{daily}");
    }

    // 20 concurrent toggles of distinct lines: all checked on disk and in SQLite.
    let toggles = body
        .lines()
        .enumerate()
        .filter(|(_, l)| l.starts_with("- [ ] h-"))
        .map(|(idx, _)| json!({"note": "HttpRace", "line": idx + 1}))
        .collect();
    all_ok(&post_all(&client, &api("tasks/toggle"), toggles).await, 200);
    let body = fs::read_to_string(vault.join("HttpRace.md")).unwrap();
    assert_eq!(
        body.lines().filter(|l| l.starts_with("- [x] h-")).count(),
        20,
        "{body}"
    );
    let done = get_json(&client, &api("tasks?note=HttpRace&status=done")).await;
    assert_eq!(done["count"], 20, "{done}");

    // 10 concurrent creates of one title: exactly one wins.
    let creates = (0..10).map(|_| json!({"title": "Same Title"})).collect();
    let results = post_all(&client, &api("notes"), creates).await;
    assert_eq!(
        results.iter().filter(|(s, _)| *s == 201).count(),
        1,
        "{results:?}"
    );
    assert!(
        results
            .iter()
            .all(|(s, _)| *s == 201 || (400..500).contains(s)),
        "{results:?}"
    );

    // Append under a heading; a missing heading is 404.
    let sections = json!({"title": "Sections", "content": "## Log\n- a\n\n## Next\n- n\n"});
    all_ok(&post_all(&client, &api("notes"), vec![sections]).await, 201);
    let under = json!({"note": "Sections", "text": "- b", "heading": "Log"});
    all_ok(
        &post_all(&client, &api("notes/append"), vec![under]).await,
        200,
    );
    let body = fs::read_to_string(vault.join("Sections.md")).unwrap();
    assert!(
        body.contains("## Log\n- a\n- b\n\n## Next\n- n\n"),
        "{body}"
    );
    let missing = json!({"note": "Sections", "text": "- c", "heading": "Missing"});
    all_ok(
        &post_all(&client, &api("notes/append"), vec![missing]).await,
        404,
    );
}
