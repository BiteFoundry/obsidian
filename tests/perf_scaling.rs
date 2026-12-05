//! Release benchmark of per-request cost and startup time at 0 and 16,000 notes.
//!
//! ```sh
//! cargo test --release --test perf_scaling -- --ignored --nocapture
//! ```
//!
//! It runs the built `bitefoundry-obsidian` as `mcp` (stdio) and `serve` processes. Each median at
//! 16,000 notes must stay within twice the median at 0 notes plus 5 ms. Point
//! `OBSIDIAN_BASELINE_BIN` at another build (for example 0.7.2) to print its numbers for the same
//! vaults, and the startup of this build on the index that build left behind.

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};

use serde_json::{json, Value};

const LARGE: usize = 16_000;
const SAMPLES: usize = 30;
const WARMUP: usize = 3;
/// Found in 10 of the 16,000 notes.
const QUERY: &str = "quill42z";

/// `notes` linked notes in 40 folders, each with a tag, an alias and a task.
fn write_vault(root: &Path, notes: usize) {
    fs::create_dir_all(root.join(".obsidian")).unwrap();
    for i in 0..notes {
        let dir = root.join(format!("Area {:02}", i % 40));
        fs::create_dir_all(&dir).unwrap();
        let body = format!(
            "---\ntags: [topic{}]\naliases: [Alias {i}]\n---\n# Note {i}\n\nSee [[Note {}]] and [[Note {}]].\n\n- [ ] Review item {i}\n\nNotes on quill{}z and the weekly plan.\n",
            i % 40,
            (i + 1) % notes,
            (i * 7 + 3) % notes,
            i % 1600,
        );
        fs::write(dir.join(format!("Note {i}.md")), body).unwrap();
    }
}

/// `bin` on `vault`, with its config and index in `home`.
fn app(bin: &Path, home: &Path, vault: &Path) -> Command {
    let mut command = Command::new(bin);
    command
        .env("OBSIDIAN_CONFIG_DIR", home.join("config"))
        .env("OBSIDIAN_DATA_DIR", home.join("data"))
        .env("OBSIDIAN_APP_CONFIG_PATH", home.join("obsidian.json"))
        .arg("--vault")
        .arg(vault);
    command
}

struct Mcp {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl Mcp {
    /// Starts `mcp` and returns once it answered `initialize`.
    fn start(mut command: Command) -> Self {
        let mut child = command
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut mcp = Self {
            stdin: child.stdin.take(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
            next_id: 0,
        };
        mcp.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "perf_scaling", "version": "1" }
            }),
        );
        mcp.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        mcp
    }

    fn send(&mut self, message: &Value) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{message}").unwrap();
        stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        loop {
            let mut line = String::new();
            let read = self.stdout.read_line(&mut line).unwrap();
            assert!(read > 0, "mcp exited during {method}");
            let reply: Value = serde_json::from_str(&line).unwrap();
            if reply["id"] == id {
                return reply;
            }
        }
    }

    fn call(&mut self, tool: &str, arguments: Value) {
        let reply = self.request(
            "tools/call",
            json!({ "name": tool, "arguments": arguments }),
        );
        assert!(
            reply.get("error").is_none() && reply["result"]["isError"] != true,
            "{tool}: {reply}"
        );
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        // EOF on stdin stops the server; it gets 30 s to close the index.
        self.stdin.take();
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Serve {
    child: Child,
    base: String,
}

impl Serve {
    /// Starts keyless `serve` on a free loopback port and returns once it listens.
    fn start(mut command: Command) -> Self {
        let mut child = command
            .args(["serve", "--port", "0", "--allow-keyless"])
            .stdin(Stdio::null())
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
            if let Some(rest) = line.strip_prefix("obsidian HTTP API listening on ") {
                break rest.split_whitespace().next().unwrap().to_string();
            }
        };
        std::thread::spawn(move || lines.for_each(|_| ()));
        Self { child, base }
    }
}

impl Drop for Serve {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

/// Median of `SAMPLES` timed runs of `op`, after `WARMUP` untimed ones.
fn median_ms(mut op: impl FnMut()) -> f64 {
    for _ in 0..WARMUP {
        op();
    }
    let mut samples: Vec<f64> = (0..SAMPLES)
        .map(|_| {
            let start = Instant::now();
            op();
            ms(start.elapsed())
        })
        .collect();
    samples.sort_by(f64::total_cmp);
    samples[SAMPLES / 2]
}

/// Milliseconds from starting `mcp` to its first `list_notes` answer.
fn first_answer_ms(bin: &Path, home: &Path, vault: &Path) -> f64 {
    let started = Instant::now();
    let mut mcp = Mcp::start(app(bin, home, vault));
    mcp.call("list_notes", json!({ "limit": 1 }));
    ms(started.elapsed())
}

struct Run {
    create_ms: f64,
    list_ms: f64,
    search_ms: f64,
    new_index_start_ms: f64,
    existing_index_start_ms: f64,
    serve_start_ms: f64,
}

/// Times `bin` on `vault`, starting with no index in `home`.
fn run(bin: &Path, home: &Path, vault: &Path, label: &str) -> Run {
    let started = Instant::now();
    let mut mcp = Mcp::start(app(bin, home, vault));
    mcp.call("list_notes", json!({ "limit": 1 }));
    let new_index_start_ms = ms(started.elapsed());
    let mut created = 0;
    let create_ms = median_ms(|| {
        created += 1;
        let title = format!("Bench {label} {created}");
        mcp.call("create_note", json!({ "title": title }));
    });
    let list_ms = median_ms(|| mcp.call("list_notes", json!({ "limit": 1 })));
    drop(mcp);
    let existing_index_start_ms = first_answer_ms(bin, home, vault);

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let client = reqwest::Client::new();
    let search = |url: &str| {
        runtime.block_on(async {
            let response = client.get(url).send().await.unwrap();
            assert!(response.status().is_success(), "{}", response.status());
            response.bytes().await.unwrap();
        });
    };
    let started = Instant::now();
    let serve = Serve::start(app(bin, home, vault));
    let url = format!("{}/api/v1/search?q={QUERY}&limit=20", serve.base);
    search(&url);
    let serve_start_ms = ms(started.elapsed());
    let search_ms = median_ms(|| search(&url));
    Run {
        create_ms,
        list_ms,
        search_ms,
        new_index_start_ms,
        existing_index_start_ms,
        serve_start_ms,
    }
}

fn report(build: &str, small: &Run, large: &Run) {
    println!("{build}: 0 notes / {LARGE} notes, ms");
    let rows = [
        ("MCP create_note, median", small.create_ms, large.create_ms),
        (
            "MCP list_notes(limit=1), median",
            small.list_ms,
            large.list_ms,
        ),
        (
            "GET /api/v1/search, median",
            small.search_ms,
            large.search_ms,
        ),
        (
            "mcp start to first answer, new index",
            small.new_index_start_ms,
            large.new_index_start_ms,
        ),
        (
            "mcp start to first answer, existing index",
            small.existing_index_start_ms,
            large.existing_index_start_ms,
        ),
        (
            "serve start to first search, existing index",
            small.serve_start_ms,
            large.serve_start_ms,
        ),
    ];
    for (name, small, large) in rows {
        println!("  {name:<46} {small:>9.2} {large:>9.2}");
    }
}

#[test]
#[ignore = "release benchmark: cargo test --release --test perf_scaling -- --ignored --nocapture"]
fn requests_at_16k_notes_cost_about_what_they_cost_in_an_empty_vault() {
    let tmp = tempfile::tempdir().unwrap();
    let small = tmp.path().join("small");
    let large = tmp.path().join("large");
    write_vault(&small, 0);
    let started = Instant::now();
    write_vault(&large, LARGE);
    println!("wrote {LARGE} notes in {:.0} ms", ms(started.elapsed()));

    let current = PathBuf::from(env!("CARGO_BIN_EXE_bitefoundry-obsidian"));
    let cur_small = run(&current, &tmp.path().join("cur-small"), &small, "cur");
    let cur_large = run(&current, &tmp.path().join("cur-large"), &large, "cur");
    report("this build", &cur_small, &cur_large);

    if let Some(baseline) = std::env::var_os("OBSIDIAN_BASELINE_BIN").map(PathBuf::from) {
        let home = tmp.path().join("base-large");
        let base_small = run(&baseline, &tmp.path().join("base-small"), &small, "base");
        let base_large = run(&baseline, &home, &large, "base");
        report(
            &format!("baseline {}", baseline.display()),
            &base_small,
            &base_large,
        );
        // The first open of the baseline's index upgrades it; the second one does not.
        let upgrade_ms = first_answer_ms(&current, &home, &large);
        let reopen_ms = first_answer_ms(&current, &home, &large);
        println!(
            "this build on the baseline's {LARGE}-note index: mcp start to first answer {upgrade_ms:.0} ms with the upgrade, {reopen_ms:.0} ms after it"
        );
    }

    for (name, small, large) in [
        ("MCP create_note", cur_small.create_ms, cur_large.create_ms),
        (
            "MCP list_notes(limit=1)",
            cur_small.list_ms,
            cur_large.list_ms,
        ),
        (
            "GET /api/v1/search",
            cur_small.search_ms,
            cur_large.search_ms,
        ),
    ] {
        assert!(
            large <= small * 2.0 + 5.0,
            "{name}: {large:.2} ms at {LARGE} notes > 2 x {small:.2} ms + 5 ms"
        );
    }
}
