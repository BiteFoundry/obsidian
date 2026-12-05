use axum::http::header;
use serde_json::{json, Value};

use super::*;

fn addr(s: &str) -> SocketAddr {
    s.parse().unwrap()
}

#[test]
fn obs01_token_is_generated_on_loopback_unless_keyless() {
    let (first, generated) = resolve_serve_token(&addr("127.0.0.1:8792"), None, false).unwrap();
    let first = first.unwrap();
    assert!(generated);
    assert_eq!(first.len(), 64);
    assert!(first.bytes().all(|b| b.is_ascii_hexdigit()));
    let (second, _) = resolve_serve_token(&addr("[::1]:8792"), None, false).unwrap();
    assert_ne!(Some(first), second);

    assert_eq!(
        resolve_serve_token(&addr("127.0.0.1:8792"), None, true).unwrap(),
        (None, false)
    );
    assert_eq!(
        resolve_serve_token(&addr("127.0.0.1:8792"), Some("mine".into()), false).unwrap(),
        (Some("mine".to_string()), false)
    );
    // A blank token counts as unset.
    let (blank, generated) =
        resolve_serve_token(&addr("127.0.0.1:8792"), Some("  ".into()), false).unwrap();
    assert!(generated && blank.is_some());

    // Combining explicit --token with --allow-keyless is rejected.
    assert!(resolve_serve_token(&addr("127.0.0.1:8792"), Some("mine".into()), true).is_err());
}

#[test]
fn obs01_non_loopback_bind_requires_token() {
    for bind in ["0.0.0.0:8792", "192.168.1.20:8792", "[::]:8792"] {
        assert!(
            resolve_serve_token(&addr(bind), None, false).is_err(),
            "{bind}"
        );
        assert!(
            resolve_serve_token(&addr(bind), None, true).is_err(),
            "{bind}"
        );
        assert!(
            resolve_serve_token(&addr(bind), Some(" ".into()), true).is_err(),
            "{bind}"
        );
        assert_eq!(
            resolve_serve_token(&addr(bind), Some("t".into()), false).unwrap(),
            (Some("t".to_string()), false),
            "{bind}"
        );
    }
}

#[test]
fn obs01_host_and_origin_validation() {
    for ok in ["192.168.1.20", "vault.internal", "::1", "[::1]"] {
        assert!(validate_allow_host(ok).is_ok(), "{ok}");
    }
    for bad in ["", "  ", "localhost:", "a/b", "u@localhost", "bad host"] {
        assert!(validate_allow_host(bad).is_err(), "{bad}");
    }

    let allowed = vec!["https://App.Example.com/".to_string()];
    assert!(bitefoundry_serve::origin_allowed(
        "https://app.example.com",
        &allowed
    ));
    for bad in [
        "null",
        "https://evil.example",
        "http://app.example.com",
        "https://app.example.com:8443",
        "http://localhost.evil.example",
        "file://localhost",
        "http://192.168.1.20",
    ] {
        assert!(!bitefoundry_serve::origin_allowed(bad, &allowed), "{bad}");
    }
}

#[test]
fn obs01_bind_address_validation_via_shared_options() {
    let valid_v4 = ServeOptions {
        allow_keyless: true,
        ..ServeOptions::default()
    }
    .to_shared("127.0.0.1", 8792);
    assert_eq!(
        validate_bind_and_auth(&valid_v4).unwrap().0,
        addr("127.0.0.1:8792")
    );

    let valid_v6 = ServeOptions {
        allow_keyless: true,
        ..ServeOptions::default()
    }
    .to_shared("::1", 8792);
    assert_eq!(
        validate_bind_and_auth(&valid_v6).unwrap().0,
        addr("[::1]:8792")
    );

    let valid_v6_bracket = ServeOptions {
        allow_keyless: true,
        ..ServeOptions::default()
    }
    .to_shared("[::1]", 8792);
    assert_eq!(
        validate_bind_and_auth(&valid_v6_bracket).unwrap().0,
        addr("[::1]:8792")
    );

    let invalid = ServeOptions::default().to_shared("not-an-ip", 8792);
    assert!(validate_bind_and_auth(&invalid).is_err());
}

struct TestHttpServer {
    _tmp: tempfile::TempDir,
    vault_root: std::path::PathBuf,
    outside_root: std::path::PathBuf,
    vault: VaultProfile,
    base: String,
    port: u16,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for TestHttpServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn spawn_contract_server(token: Option<&str>, policy: ServePolicy) -> TestHttpServer {
    let tmp = tempfile::tempdir().unwrap();
    let vault_root = tmp.path().join("vault");
    let projects_dir = vault_root.join("Projects");
    let outside_root = tmp.path().join("outside");
    std::fs::create_dir_all(&projects_dir).unwrap();
    std::fs::create_dir_all(&outside_root).unwrap();

    std::fs::write(
        vault_root.join("Home.md"),
        "# Home\n\nWelcome to the contract test vault. See [[Architecture]].\n",
    )
    .unwrap();
    std::fs::write(
        projects_dir.join("Architecture.md"),
        "---\ntags: [architecture, rust]\n---\n\n# Architecture\n\nRaft consensus storage notes.\n",
    )
    .unwrap();
    std::fs::write(
        outside_root.join("secret.md"),
        "# Secret\n\nTOP-SECRET-OUTSIDE-CONTENT\n",
    )
    .unwrap();

    let vault = crate::vault::vault_from_dir(&vault_root, Some("ContractVault"));
    let mut cfg = AppConfig::default();
    cfg.upsert_vault(vault.clone(), true);
    let storage = Storage::open_in_memory().unwrap();
    storage.sync_vault(&vault).unwrap();

    let state = Arc::new(ServeState {
        cfg,
        default_vault: vault.clone(),
        storage,
        token: token.map(str::to_string),
    });
    let app = build_router_with_policy(state, policy);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local_addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    TestHttpServer {
        _tmp: tmp,
        vault_root,
        outside_root,
        vault,
        base: format!("http://{local_addr}"),
        port: local_addr.port(),
        task,
    }
}

#[tokio::test]
async fn http_health_returns_ok_and_note_count() {
    let server = spawn_contract_server(None, ServePolicy::default()).await;
    let client = reqwest::Client::new();

    let resp = client
        .get(format!("{}/health", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["ok"], true);
    assert_eq!(body["service"], "obsidian-cli");
    assert_eq!(body["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(body["vault"], "ContractVault");
    assert_eq!(body["vault_id"], server.vault.id);
    assert_eq!(body["notes"], 2);
}

#[tokio::test]
async fn http_list_vaults_returns_registered_vault_metadata() {
    let server = spawn_contract_server(None, ServePolicy::default()).await;
    let client = reqwest::Client::new();

    let resp = client
        .get(format!("{}/api/v1/vaults", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["ok"], true);
    let vaults = body["vaults"].as_array().expect("vaults array");
    let found = vaults
        .iter()
        .find(|v| v["id"] == server.vault.id)
        .expect("registered temp vault must be listed");
    assert_eq!(found["name"], "ContractVault");
    assert_eq!(found["active"], true);
    assert_eq!(found["exists"], true);
    assert_eq!(found["note_count"], 2);
}

#[tokio::test]
async fn http_list_notes_and_folder_filter() {
    let server = spawn_contract_server(None, ServePolicy::default()).await;
    let client = reqwest::Client::new();

    let all_resp = client
        .get(format!("{}/api/v1/notes", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(all_resp.status(), StatusCode::OK);
    let all_body: Value = all_resp.json().await.unwrap();
    assert_eq!(all_body["ok"], true);
    assert_eq!(all_body["count"], 2);
    let rel_paths: Vec<&str> = all_body["notes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|n| n["rel_path"].as_str())
        .collect();
    assert!(rel_paths.contains(&"Home.md"), "{rel_paths:?}");
    assert!(
        rel_paths.contains(&"Projects/Architecture.md"),
        "{rel_paths:?}"
    );

    let folder_resp = client
        .get(format!("{}/api/v1/notes", server.base))
        .query(&[("folder", "Projects")])
        .send()
        .await
        .unwrap();
    assert_eq!(folder_resp.status(), StatusCode::OK);
    let folder_body: Value = folder_resp.json().await.unwrap();
    assert_eq!(folder_body["ok"], true);
    assert_eq!(folder_body["count"], 1);
    assert_eq!(
        folder_body["notes"][0]["rel_path"],
        "Projects/Architecture.md"
    );
}

#[tokio::test]
async fn http_search_returns_matching_markdown_notes() {
    let server = spawn_contract_server(None, ServePolicy::default()).await;
    let client = reqwest::Client::new();

    let hit_resp = client
        .get(format!("{}/api/v1/search", server.base))
        .query(&[("q", "consensus")])
        .send()
        .await
        .unwrap();
    assert_eq!(hit_resp.status(), StatusCode::OK);
    let hit_body: Value = hit_resp.json().await.unwrap();
    assert_eq!(hit_body["ok"], true);
    assert_eq!(hit_body["query"], "consensus");
    assert_eq!(hit_body["count"], 1);
    assert_eq!(
        hit_body["results"][0]["rel_path"],
        "Projects/Architecture.md"
    );

    let miss_resp = client
        .get(format!("{}/api/v1/search", server.base))
        .query(&[("q", "unmatched_sentinel_xyz")])
        .send()
        .await
        .unwrap();
    assert_eq!(miss_resp.status(), StatusCode::OK);
    let miss_body: Value = miss_resp.json().await.unwrap();
    assert_eq!(miss_body["ok"], true);
    assert_eq!(miss_body["count"], 0);
    assert_eq!(miss_body["results"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn http_bearer_token_auth_enforcement() {
    let token = "contract-secret-token-1234";
    let server = spawn_contract_server(Some(token), ServePolicy::default()).await;
    let client = reqwest::Client::new();

    // /health stays accessible without a Bearer token.
    let health = client
        .get(format!("{}/health", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(health.status(), StatusCode::OK);

    // Missing token on /api/v1/* -> 401.
    for path in [
        "/api/v1/vaults",
        "/api/v1/notes",
        "/api/v1/search?q=consensus",
    ] {
        let missing = client
            .get(format!("{}{path}", server.base))
            .send()
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::UNAUTHORIZED, "{path}");
        let body: Value = missing.json().await.unwrap();
        assert_eq!(body["ok"], false, "{path}");
        assert_eq!(body["error"]["code"], "unauthorized", "{path}");
    }

    // Wrong token or wrong auth scheme -> 401.
    for auth in ["Bearer wrong-token", "Basic dXNlcjpwYXNz", token] {
        let resp = client
            .get(format!("{}/api/v1/notes", server.base))
            .header(header::AUTHORIZATION, auth)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{auth}");
    }

    // Valid Bearer token -> 200.
    for path in [
        "/api/v1/vaults",
        "/api/v1/notes",
        "/api/v1/search?q=consensus",
    ] {
        let valid = client
            .get(format!("{}{path}", server.base))
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .send()
            .await
            .unwrap();
        assert_eq!(valid.status(), StatusCode::OK, "{path}");
        let body: Value = valid.json().await.unwrap();
        assert_eq!(body["ok"], true, "{path}");
    }
}

#[tokio::test]
async fn http_foreign_origin_host_and_cross_site_rejected() {
    let server = spawn_contract_server(None, ServePolicy::default()).await;
    let client = reqwest::Client::new();

    for origin in [
        "https://evil.example",
        "null",
        "http://localhost.evil.example",
    ] {
        for path in ["/health", "/api/v1/notes"] {
            let resp = client
                .get(format!("{}{path}", server.base))
                .header(header::ORIGIN, origin)
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{origin} {path}");
            let body: Value = resp.json().await.unwrap();
            assert_eq!(body["ok"], false);
            assert_eq!(body["error"]["code"], "forbidden_origin");
        }
    }

    for host in ["evil.example:8792", "192.0.2.10:8792", "localhost.evil"] {
        for path in ["/health", "/api/v1/notes"] {
            let resp = client
                .get(format!("{}{path}", server.base))
                .header(header::HOST, host)
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{host} {path}");
            let body: Value = resp.json().await.unwrap();
            assert_eq!(body["ok"], false);
            assert_eq!(body["error"]["code"], "forbidden_host");
        }
    }

    // Sec-Fetch-Site: cross-site without an explicitly allowed Origin is refused.
    let cross_site = client
        .get(format!("{}/api/v1/notes", server.base))
        .header("sec-fetch-site", "cross-site")
        .send()
        .await
        .unwrap();
    assert_eq!(cross_site.status(), StatusCode::FORBIDDEN);
    let body: Value = cross_site.json().await.unwrap();
    assert_eq!(body["ok"], false);
    assert_eq!(body["error"]["code"], "cross_site_forbidden");

    // Explicitly allow-listed host + origin succeed and emit the exact CORS header.
    let custom = spawn_contract_server(
        None,
        ServePolicy {
            extra_hosts: vec!["vault.internal".into()],
            allowed_origins: vec!["https://app.example.com".into()],
            ..ServePolicy::default()
        },
    )
    .await;
    let ok_resp = client
        .get(format!("{}/health", custom.base))
        .header(header::HOST, format!("vault.internal:{}", custom.port))
        .header(header::ORIGIN, "https://app.example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(ok_resp.status(), StatusCode::OK);
    assert_eq!(
        ok_resp
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|v| v.to_str().ok()),
        Some("https://app.example.com")
    );
}

#[tokio::test]
async fn http_unknown_route_returns_404() {
    let server = spawn_contract_server(None, ServePolicy::default()).await;
    let client = reqwest::Client::new();

    for path in ["/api/v1/does-not-exist", "/no-such-endpoint"] {
        let resp = client
            .get(format!("{}{path}", server.base))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{path}");
    }
}

#[tokio::test]
async fn http_path_traversal_rejected() {
    let server = spawn_contract_server(None, ServePolicy::default()).await;
    let client = reqwest::Client::new();

    for bad_path in [
        "/api/v1/notes/..%2Foutside%2Fsecret.md",
        "/api/v1/notes/..%5Coutside%5Csecret.md",
        "/api/v1/notes/Projects%2F..%2F..%2Foutside%2Fsecret.md",
    ] {
        let resp = client
            .get(format!("{}{bad_path}", server.base))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{bad_path}");
        let text = resp.text().await.unwrap();
        assert!(!text.contains("TOP-SECRET-OUTSIDE-CONTENT"), "{text}");
    }

    let daily = client
        .post(format!("{}/api/v1/daily", server.base))
        .json(&json!({ "date": "../../x" }))
        .send()
        .await
        .unwrap();
    assert_eq!(daily.status(), StatusCode::BAD_REQUEST);

    // Creating a note with traversal folder must be rejected and leave outside_root untouched.
    let create_resp = client
        .post(format!("{}/api/v1/notes", server.base))
        .json(&json!({
            "title": "escape",
            "folder": "../outside",
            "content": "should not be written"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(create_resp.status(), StatusCode::BAD_REQUEST);
    let body: Value = create_resp.json().await.unwrap();
    assert_eq!(body["ok"], false);
    assert!(!server.outside_root.join("escape.md").exists());
    assert!(!server.vault_root.join("escape.md").exists());
}
