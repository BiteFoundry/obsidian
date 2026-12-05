use std::fs;

use bitefoundry_mcp::{
    run_io, validate_schema_additional_properties, INVALID_REQUEST, MAX_RPC_LINE_BYTES,
};
use serde_json::{json, Value};
use tokio::io::BufReader;

use super::*;
use crate::vault::vault_from_dir;

fn setup_test_mcp() -> (tempfile::TempDir, McpServer) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("vault");
    fs::create_dir_all(root.join("Attachments")).unwrap();
    fs::write(root.join("Attachments/diagram.png"), b"\x89PNG\r\n\x1a\n").unwrap();
    fs::write(
        root.join("Target.md"),
        "---\nzeta: 42\nalpha: draft\nowner:\n  name: alice\naliases:\n  - TAlias\ntags:\n  - design\n---\n\n# Overview\n\nSee [[Other]] and [Docs](https://example.com/docs).\n![[Attachments/diagram.png]]\n\n- [ ] Ship fix\n- [x] Write test\n",
    )
    .unwrap();
    fs::write(
        root.join("Other.md"),
        "# Other\n\nLinks back to [[Target]].\n",
    )
    .unwrap();
    fs::write(root.join("Plain.md"), "# Plain\n\nNo frontmatter here.\n").unwrap();

    let vault = vault_from_dir(&root, Some("TestVault"));
    let storage = Storage::open_in_memory().unwrap();
    let cfg = AppConfig {
        active_vault: vault.name.clone(),
        vaults: vec![vault.clone()],
        ..AppConfig::default()
    };
    let server = McpServer::new(cfg, vault.clone(), storage);
    server.storage.sync_vault(&vault).unwrap();
    server
        .storage
        .toggle_bookmark(&vault.id, "Target.md")
        .unwrap();
    (tmp, server)
}

#[test]
fn read_note_compact_surfaces_sorted_frontmatter_keys_and_omitted_counts() {
    let (_tmp, mcp) = setup_test_mcp();

    let compact = mcp
        .dispatch_tool("read_note", &json!({ "note": "Target" }))
        .unwrap();
    assert_eq!(compact["rel_path"], "Target.md");
    assert_eq!(
        compact["omitted"]["frontmatter_keys"],
        json!(["aliases", "alpha", "owner", "tags", "zeta"])
    );
    let omitted_fields = compact["omitted"]["fields"].as_array().unwrap();
    assert!(
        !omitted_fields.iter().any(|v| v == "frontmatter"),
        "bare static 'frontmatter' should be replaced by frontmatter_keys"
    );
    assert_eq!(compact["omitted"]["backlinks"], 1);
    assert_eq!(compact["omitted"]["outgoing_links"], 2);
    assert_eq!(compact["omitted"]["tasks"], 2);
    assert!(compact["omitted"]["images"].is_null());

    let plain = mcp
        .dispatch_tool("read_note", &json!({ "note": "Plain" }))
        .unwrap();
    assert_eq!(plain["omitted"]["frontmatter_keys"], json!([]));
}

#[test]
fn read_note_full_mode_includes_bookmarked_size_images_and_md_links() {
    let (_tmp, mcp) = setup_test_mcp();

    let full = mcp
        .dispatch_tool("read_note", &json!({ "note": "Target", "compact": false }))
        .unwrap();
    assert_eq!(full["is_bookmarked"], true);
    assert!(full["size_bytes"].as_i64().unwrap() > 0);
    let images = full["images"].as_array().unwrap();
    assert_eq!(images.len(), 1);
    assert_eq!(images[0]["raw_target"], "Attachments/diagram.png");
    let md_links = full["md_links"].as_array().unwrap();
    assert_eq!(md_links.len(), 1);
    assert_eq!(md_links[0]["label"], "Docs");
    assert_eq!(md_links[0]["url"], "https://example.com/docs");
}

#[test]
fn read_note_selective_fields_projection_and_missing_fields() {
    let (_tmp, mcp) = setup_test_mcp();

    // Schema advertises `fields`.
    let defs = tool_definitions();
    let read_def = defs.iter().find(|t| t["name"] == "read_note").unwrap();
    assert!(read_def["inputSchema"]["properties"]["fields"].is_object());

    // Metadata/frontmatter-only projection omits note body & raw_markdown.
    let projected = mcp
        .dispatch_tool(
            "read_note",
            &json!({
                "note": "Target",
                "fields": [
                    "frontmatter.alpha",
                    "frontmatter.owner.name",
                    "frontmatter.nonexistent",
                    "is_bookmarked",
                    "size_bytes",
                    "tasks",
                    "backlinks",
                    "outgoing_links",
                    "bogus_field"
                ]
            }),
        )
        .unwrap();
    assert_eq!(projected["rel_path"], "Target.md");
    assert_eq!(projected["title"], "Target");
    assert!(projected.get("raw_markdown").is_none());
    assert!(projected.get("body").is_none());
    assert_eq!(projected["frontmatter"]["alpha"], "draft");
    assert_eq!(projected["frontmatter"]["owner.name"], "alice");
    assert_eq!(projected["is_bookmarked"], true);
    assert!(projected["size_bytes"].as_i64().unwrap() > 0);
    assert_eq!(projected["tasks"].as_array().unwrap().len(), 2);
    assert_eq!(projected["backlinks"].as_array().unwrap().len(), 1);
    assert_eq!(projected["outgoing_links"].as_array().unwrap().len(), 2);
    assert_eq!(
        projected["missing_fields"],
        json!(["frontmatter.nonexistent", "bogus_field"])
    );

    // Requesting full frontmatter + body + images + md_links works and has no missing_fields.
    let with_body = mcp
        .dispatch_tool(
            "read_note",
            &json!({
                "note": "Target",
                "fields": ["frontmatter", "body", "raw_markdown", "images", "md_links"]
            }),
        )
        .unwrap();
    assert!(with_body.get("missing_fields").is_none());
    assert_eq!(with_body["frontmatter"]["zeta"], 42);
    assert!(with_body["body"].as_str().unwrap().contains("# Overview"));
    assert!(!with_body["body"].as_str().unwrap().contains("zeta: 42"));
    assert!(with_body["raw_markdown"]
        .as_str()
        .unwrap()
        .contains("zeta: 42"));
    assert_eq!(with_body["images"].as_array().unwrap().len(), 1);
    assert_eq!(with_body["md_links"].as_array().unwrap().len(), 1);
}

#[test]
fn vaultless_mcp_serves_handshake_catalog_list_vaults_explicit_vault_and_actionable_error() {
    let storage = Storage::open_in_memory().unwrap();
    let mcp = McpServer::new_optional(AppConfig::default(), None, storage);

    let init = mcp
        .handle_rpc(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {}
        }))
        .unwrap();
    assert_eq!(init["result"]["protocolVersion"], PROTOCOL_VERSION);
    assert_eq!(
        init["result"]["serverInfo"]["name"],
        "@bitefoundry/obsidian"
    );

    // Older clients requesting 2024-11-05 negotiate cleanly.
    let init_2024 = mcp
        .handle_rpc(&json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "initialize",
            "params": { "protocolVersion": "2024-11-05" }
        }))
        .unwrap();
    assert_eq!(init_2024["result"]["protocolVersion"], "2024-11-05");

    let ping = mcp
        .handle_rpc(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "ping"
        }))
        .unwrap();
    assert_eq!(ping["result"], json!({}));

    let listed = mcp
        .handle_rpc(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/list"
        }))
        .unwrap();
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 21);

    let list_vaults = mcp
        .handle_rpc(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "list_vaults", "arguments": {} }
        }))
        .unwrap();
    assert_eq!(list_vaults["result"]["isError"], false);
    let vaults_payload: Value = serde_json::from_str(
        list_vaults["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    let vaults = vaults_payload["vaults"].as_array().unwrap();
    assert!(
        vaults.iter().all(|v| v["active"] == false),
        "no vault should be marked active when default_vault is None"
    );

    let missing = mcp
        .handle_rpc(&json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": { "name": "list_notes", "arguments": {} }
        }))
        .unwrap();
    assert_eq!(missing["result"]["isError"], true);
    let missing_text = missing["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        missing_text.contains(
            "No Obsidian vault configured. Run 'bitefoundry-obsidian vaults add <path>' or pass the 'vault' argument."
        ),
        "unexpected error text: {missing_text}"
    );

    // Explicit `vault` argument works by path, name, and ID even when default_vault is None,
    // while unregistered directories remain rejected.
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("ExplicitVault");
    let outside = tmp.path().join("UnregisteredVault");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(root.join("Alpha.md"), "# Alpha\n\nHello vaultless MCP.\n").unwrap();

    let vault = vault_from_dir(&root, Some("ExplicitVault"));
    let cfg = AppConfig {
        vaults: vec![vault.clone()],
        ..AppConfig::default()
    };
    let mcp_with_reg = McpServer::new_optional(cfg, None, Storage::open_in_memory().unwrap());

    let path_spec = root.to_string_lossy().to_string();
    for spec in [path_spec.as_str(), vault.name.as_str(), vault.id.as_str()] {
        let note = mcp_with_reg
            .dispatch_tool("read_note", &json!({ "note": "Alpha", "vault": spec }))
            .unwrap_or_else(|e| panic!("explicit vault '{spec}' failed: {e}"));
        assert_eq!(note["rel_path"], "Alpha.md");
        assert!(note["raw_markdown"]
            .as_str()
            .unwrap()
            .contains("Hello vaultless MCP."));
    }

    let no_vault_err = mcp_with_reg
        .dispatch_tool("list_notes", &json!({}))
        .unwrap_err();
    assert!(no_vault_err.to_string().contains(
        "No Obsidian vault configured. Run 'bitefoundry-obsidian vaults add <path>' or pass the 'vault' argument."
    ));

    let outside_err = mcp_with_reg
        .dispatch_tool(
            "list_notes",
            &json!({ "vault": outside.to_string_lossy().to_string() }),
        )
        .unwrap_err();
    assert!(
        outside_err.to_string().contains("is not registered"),
        "unexpected unregistered error: {outside_err}"
    );
}

#[tokio::test]
async fn tools_call_includes_matching_structured_content() {
    let (_tmp, mcp) = setup_test_mcp();
    let args = json!({ "note": "Target" });
    let expected = mcp.dispatch_tool("read_note", &args).unwrap();
    let req = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": "read_note", "arguments": args }
    });

    let sync_response = mcp.handle_rpc(&req).unwrap();
    let async_response = mcp.handle_rpc_line(&req.to_string()).await.unwrap();
    assert_eq!(sync_response, async_response);
    let result = &async_response["result"];
    assert_eq!(result["isError"], false);
    assert_eq!(result["structuredContent"], expected);
    let text = result["content"][0]["text"].as_str().unwrap();
    assert_eq!(serde_json::from_str::<Value>(text).unwrap(), expected);
}

#[test]
fn read_only_mcp_hides_and_rejects_write_tools() {
    let (_tmp, mcp) = setup_test_mcp();
    let mcp = mcp.with_read_only(true);
    let listed = mcp
        .handle_rpc(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))
        .unwrap();
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|tool| tool["name"] == "read_note"));
    assert!(tools
        .iter()
        .all(|tool| tool["annotations"]["readOnlyHint"] == true));
    for (name, args) in [
        ("create_note", json!({ "title": "Created" })),
        ("delete_note", json!({ "note": "Target", "confirm": true })),
    ] {
        assert!(tools.iter().all(|tool| tool["name"] != name));
        let response = mcp
            .handle_rpc(&json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": { "name": name, "arguments": args }
            }))
            .unwrap();
        let result = &response["result"];
        assert_eq!(result["isError"], true);
        assert!(result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("--read-only"));
    }
}

#[tokio::test]
async fn max_output_chars_truncates_large_tool_output_as_valid_json() {
    let (_tmp, mcp) = setup_test_mcp();
    let full = mcp.dispatch_tool("list_notes", &json!({})).unwrap();
    let max_output_chars = full.to_string().chars().count() - 1;
    let mcp = mcp.with_max_output_chars(max_output_chars);
    let response = mcp
        .handle_rpc_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_notes"}}"#,
        )
        .await
        .unwrap();
    let result = &response["result"];
    assert_eq!(result["isError"], false);
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.chars().count() <= max_output_chars);
    let truncated = &result["structuredContent"];
    assert_eq!(&serde_json::from_str::<Value>(text).unwrap(), truncated);
    let full_notes = full["notes"].as_array().unwrap();
    let notes = truncated["notes"].as_array().unwrap();
    assert!(notes.len() < full_notes.len());
    assert!(full_notes.starts_with(notes));
    assert_eq!(
        truncated["truncated"]["omitted_items"],
        full_notes.len() - notes.len()
    );
}

#[tokio::test]
async fn mcp_stdio_rejects_oversized_line_and_recovers_on_next_frame() {
    let (_tmp, mcp) = setup_test_mcp();
    assert_eq!(mcp.server_config().max_line_bytes, MAX_RPC_LINE_BYTES);

    let mut input = Vec::new();
    input.extend_from_slice(&vec![b'a'; 512]);
    input.push(b'\n');
    input.extend_from_slice(br#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#);
    input.push(b'\n');

    let mut output = Vec::new();
    let cfg = mcp.server_config().with_max_line_bytes(128);
    run_io(
        cfg,
        mcp.build_handler(),
        BufReader::new(input.as_slice()),
        &mut output,
    )
    .await
    .unwrap();

    let lines: Vec<Value> = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["error"]["code"], INVALID_REQUEST);
    assert_eq!(lines[1]["id"], 7);
    assert_eq!(lines[1]["result"], json!({}));
}

#[test]
fn delete_note_requires_explicit_confirm_true_via_rpc() {
    let (_tmp, mcp) = setup_test_mcp();
    let resp = mcp
        .handle_rpc(&json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": { "name": "delete_note", "arguments": { "note": "Plain.md", "confirm": false } }
        }))
        .unwrap();
    assert_eq!(resp["result"]["isError"], true);
}

#[test]
fn all_tool_definitions_include_mcp_2025_annotations_and_strict_schemas() {
    let defs = tool_definitions();
    assert_eq!(defs.len(), 21);

    for def in &defs {
        let name = def["name"].as_str().expect("tool name");
        let ann = def["annotations"]
            .as_object()
            .unwrap_or_else(|| panic!("tool '{name}' missing annotations object"));
        let title = ann
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("tool '{name}' missing annotations.title"));
        assert!(
            !title.trim().is_empty(),
            "tool '{name}' has empty annotations.title"
        );
        assert!(
            ann.get("readOnlyHint").and_then(Value::as_bool).is_some(),
            "tool '{name}' missing boolean readOnlyHint"
        );
        assert!(
            ann.get("destructiveHint")
                .and_then(Value::as_bool)
                .is_some(),
            "tool '{name}' missing boolean destructiveHint"
        );
        assert!(
            ann.get("idempotentHint").and_then(Value::as_bool).is_some(),
            "tool '{name}' missing boolean idempotentHint"
        );
        assert_eq!(
            ann.get("openWorldHint").and_then(Value::as_bool),
            Some(false),
            "tool '{name}' must set openWorldHint: false for local vaults"
        );

        validate_schema_additional_properties(&def["inputSchema"])
            .unwrap_or_else(|e| panic!("tool '{name}' schema failed check: {e}"));
    }

    let by_name = |target: &str| -> &Value {
        defs.iter()
            .find(|d| d["name"] == target)
            .unwrap_or_else(|| panic!("missing tool {target}"))
    };
    assert_eq!(by_name("list_vaults")["annotations"]["readOnlyHint"], true);
    assert_eq!(by_name("read_note")["annotations"]["readOnlyHint"], true);
    assert_eq!(by_name("delete_note")["annotations"]["readOnlyHint"], false);
    assert_eq!(
        by_name("delete_note")["annotations"]["destructiveHint"],
        true
    );
    // `overwrite: true` approves a write_note replace; no second `confirm` is asked for.
    let write_note = by_name("write_note");
    assert_eq!(write_note["annotations"]["destructiveHint"], true);
    assert_eq!(write_note["annotations"]["readOnlyHint"], false);
    assert_eq!(
        write_note["inputSchema"]["required"],
        json!(["note", "content", "overwrite"])
    );
    assert_eq!(
        by_name("toggle_task")["annotations"]["idempotentHint"],
        false
    );
    assert_eq!(
        by_name("update_frontmatter")["annotations"]["idempotentHint"],
        true
    );
}

#[test]
fn list_notes_find_by_tag_and_find_orphans_keep_frontmatter() {
    let (tmp, mcp) = setup_test_mcp();
    fs::write(
        tmp.path().join("vault/Lonely.md"),
        "---\nkind: solo\ntags: [design/sub]\n---\n\n# Lonely\n",
    )
    .unwrap();

    let listed = mcp.dispatch_tool("list_notes", &json!({})).unwrap();
    let target = listed["notes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["rel_path"] == "Target.md")
        .unwrap();
    assert_eq!(target["frontmatter"]["alpha"], "draft");

    let tagged = mcp
        .dispatch_tool("find_by_tag", &json!({ "tag": "#design" }))
        .unwrap();
    let paths: Vec<&str> = tagged["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["rel_path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["Lonely.md", "Target.md"]);
    assert_eq!(tagged["notes"][1]["frontmatter"]["zeta"], 42);
    assert_eq!(tagged["notes"][1]["backlink_count"], 1);

    let orphans = mcp.dispatch_tool("find_orphans", &json!({})).unwrap();
    let lonely = orphans["orphans"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["rel_path"] == "Lonely.md")
        .unwrap();
    assert_eq!(lonely["frontmatter"]["kind"], "solo");

    // The TUI list returns the same notes without parsing frontmatter.
    let vault_id = &mcp.default_vault.as_ref().unwrap().id;
    let full = mcp.storage.list_notes(vault_id, None).unwrap();
    let tui = mcp
        .storage
        .list_notes_without_frontmatter(vault_id)
        .unwrap();
    let rel_paths = |notes: &[crate::models::NoteSummary]| {
        notes.iter().map(|n| n.rel_path.clone()).collect::<Vec<_>>()
    };
    assert_eq!(rel_paths(&tui), rel_paths(&full));
    assert!(tui.iter().all(|n| n.frontmatter.is_empty()));
    assert!(full.iter().any(|n| !n.frontmatter.is_empty()));
}
