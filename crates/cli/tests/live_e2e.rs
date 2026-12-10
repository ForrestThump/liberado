//! Hermetic live E2E test harness (`just e2e`).
//!
//! Boots a real `liberado serve` child process against a temporary vault, temporary `liberado.db`,
//! temporary converged session store, local OpenAI-compatible mock LLM HTTP server, and the real
//! `liberado-chat-search-mcp` stdio binary. Exercises real HTTP auth + CSRF bands, real outbox and
//! reminder routes (including vault task completion), a real stdio MCP tool call, and — when the
//! release WebUI bundle and headless Chrome/Edge are present (or `LIBERADO_E2E_REQUIRE_WEBUI=1`) —
//! real headless WebUI flows with zero stubbed `/api/*` handlers.
//!
//! Every test writes durable evidence under `.liberado/e2e/<run-id>/<test>/` (see `artifact.rs`),
//! so a green run and a red run both leave a record. `LIBERADO_E2E_ARTIFACT_DIR` moves that root.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// A test target is a crate root, so the module needs an explicit path.
#[path = "live_e2e/artifact.rs"]
mod artifact;

use artifact::Artifact;
use liberado_common::UtcStamp;
use liberado_outbox::{NewReminder, Outbox, OutboxSource, TASK_DUE};
use reqwest::header::{AUTHORIZATION, COOKIE, SET_COOKIE};
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const HUMAN_TOKEN: &str = "e2e-human-token-000000000001";
const AGENT_TOKEN: &str = "e2e-agent-token-000000000002";
const PROVIDER_KEY: &str = "e2e-provider-key-0000000003";
const TEST_VAPID_PUBLIC: &str =
    "BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8";
const TEST_VAPID_PRIVATE: &str = "yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw";
const SEED_NEEDLE: &str = "e2e-golden-needle-7429";
const SEED_TITLE: &str = "E2E Seeded Note";

// ── Local OpenAI-compatible mock LLM HTTP server ─────────────────────────────

struct MockLlm {
    addr: String,
    requests: Arc<Mutex<Vec<Value>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MockLlm {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl MockLlm {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let recorded = Arc::clone(&recorded);
                tokio::spawn(async move {
                    let _ = handle_mock_llm_conn(stream, recorded).await;
                });
            }
        });
        Self {
            addr,
            requests,
            task,
        }
    }

    fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }
}

async fn handle_mock_llm_conn(
    mut stream: TcpStream,
    recorded: Arc<Mutex<Vec<Value>>>,
) -> std::io::Result<()> {
    let (method, path, body) = read_http_request(&mut stream).await?;
    let (status, payload) = if method == "GET" && path.ends_with("/models") {
        (200, json!({ "data": [{ "id": "e2e-mock-model" }] }))
    } else if method == "POST" && path.ends_with("/chat/completions") {
        let req: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        recorded.lock().unwrap().push(req.clone());
        (200, build_mock_completion(&req))
    } else {
        (404, json!({ "error": "not found" }))
    };
    write_json_response(&mut stream, status, &payload).await
}

async fn read_http_request(stream: &mut TcpStream) -> std::io::Result<(String, String, Vec<u8>)> {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 2048];
    let header_end = loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "closed before headers",
            ));
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = find_header_end(&buf) {
            break pos;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts.next().unwrap_or_default().to_string();
    let content_len = lines
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            if k.eq_ignore_ascii_case("content-length") {
                v.trim().parse::<usize>().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);
    let body_start = header_end + 4;
    while buf.len() < body_start + content_len {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    Ok((method, path, buf[body_start..].to_vec()))
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

async fn write_json_response(
    stream: &mut TcpStream,
    status: u16,
    body: &Value,
) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(body).unwrap();
    let reason = if status == 200 { "OK" } else { "Not Found" };
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        bytes.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(&bytes).await?;
    stream.flush().await
}

fn build_mock_completion(req: &Value) -> Value {
    let messages = req["messages"].as_array().cloned().unwrap_or_default();
    if let Some(tool_text) = last_tool_result(&messages) {
        let reply = if tool_text.contains(SEED_NEEDLE) && tool_text.contains(SEED_TITLE) {
            format!("MCP-VERIFIED: found {SEED_NEEDLE}")
        } else {
            format!("MCP-TOOL-OUTPUT-MISMATCH: {tool_text}")
        };
        return text_completion(&reply);
    }
    if has_user_probe(&messages, "search-mcp-probe") {
        if let Some(tool_name) = find_tool_name(req, "search_conversations") {
            return tool_call_completion(
                &tool_name,
                &json!({ "query": SEED_NEEDLE, "regex": false, "limit": 5 }).to_string(),
            );
        }
        return text_completion("MISSING_CHAT_SEARCH_TOOL");
    }
    text_completion("E2E-MOCK-OK")
}

fn last_tool_result(messages: &[Value]) -> Option<String> {
    messages
        .iter()
        .rev()
        .find(|m| m["role"].as_str() == Some("tool"))
        .and_then(|m| m["content"].as_str())
        .map(str::to_string)
}

fn has_user_probe(messages: &[Value], probe: &str) -> bool {
    messages.iter().any(|m| {
        m["role"].as_str() == Some("user")
            && m["content"].as_str().is_some_and(|c| c.contains(probe))
    })
}

fn find_tool_name(req: &Value, needle: &str) -> Option<String> {
    req["tools"].as_array()?.iter().find_map(|entry| {
        let name = entry["function"]["name"].as_str()?;
        name.contains(needle).then(|| name.to_string())
    })
}

fn text_completion(content: &str) -> Value {
    json!({
        "id": "chatcmpl-e2e",
        "object": "chat.completion",
        "model": "e2e-mock-model",
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": content },
            "finish_reason": "stop"
        }],
        "usage": { "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15 }
    })
}

fn tool_call_completion(name: &str, arguments: &str) -> Value {
    json!({
        "id": "chatcmpl-e2e-tool",
        "object": "chat.completion",
        "model": "e2e-mock-model",
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_e2e_1",
                    "type": "function",
                    "function": { "name": name, "arguments": arguments }
                }]
            },
            "finish_reason": "tool_calls"
        }],
        "usage": { "prompt_tokens": 12, "completion_tokens": 8, "total_tokens": 20 }
    })
}

// ── Hermetic live daemon harness ─────────────────────────────────────────────

struct LiveDaemon {
    _root: tempfile::TempDir,
    vault_dir: PathBuf,
    data_dir: PathBuf,
    config_dir: PathBuf,
    stderr_log: PathBuf,
    origin: String,
    child: Child,
    mock_llm: MockLlm,
    evidence_dir: Option<PathBuf>,
}

impl Drop for LiveDaemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(dir) = self.evidence_dir.clone() {
            artifact::capture_daemon(&dir, self);
        }
    }
}

impl LiveDaemon {
    async fn start(evidence_dir: Option<&Path>) -> Self {
        Self::start_with_env(&[], evidence_dir).await
    }

    async fn start_with_env(extra_env: &[(&str, String)], evidence_dir: Option<&Path>) -> Self {
        let root = tempfile::tempdir().unwrap();
        let vault_dir = root.path().join("vault");
        let data_dir = root.path().join("data");
        let config_dir = root.path().join("config");
        std::fs::create_dir_all(vault_dir.join("Tasks")).unwrap();
        std::fs::create_dir_all(data_dir.join("sessions")).unwrap();
        std::fs::create_dir_all(&config_dir).unwrap();

        seed_vault_and_sessions(&vault_dir, &data_dir);
        Self::boot(
            root,
            vault_dir,
            data_dir,
            config_dir,
            extra_env,
            evidence_dir,
        )
        .await
    }

    async fn start_restored(
        vault_dir: PathBuf,
        data_dir: PathBuf,
        evidence_dir: Option<&Path>,
    ) -> Self {
        let root = tempfile::tempdir().unwrap();
        let config_dir = root.path().join("config");
        std::fs::create_dir_all(&config_dir).unwrap();
        Self::boot(root, vault_dir, data_dir, config_dir, &[], evidence_dir).await
    }

    async fn boot(
        root: tempfile::TempDir,
        vault_dir: PathBuf,
        data_dir: PathBuf,
        config_dir: PathBuf,
        extra_env: &[(&str, String)],
        evidence_dir: Option<&Path>,
    ) -> Self {
        let stderr_log = root.path().join("daemon.stderr.log");
        let mock_llm = MockLlm::start().await;
        let port = reserve_loopback_port();
        let mcp_bin = resolve_chat_search_mcp_bin();
        write_config_files(
            &config_dir,
            &vault_dir,
            port,
            &mock_llm.base_url(),
            &mcp_bin,
        );

        let stderr_file = std::fs::File::create(&stderr_log).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_liberado"));
        cmd.arg("serve")
            .arg(&vault_dir)
            .env("LIBERADO_CONFIG_DIR", &config_dir)
            .env("LIBERADO_DATA_DIR", &data_dir)
            .env("LIBERADO_E2E_PROVIDER_KEY", PROVIDER_KEY)
            .env("LIBERADO_E2E_HUMAN_TOKEN", HUMAN_TOKEN)
            .env("LIBERADO_E2E_AGENT_TOKEN", AGENT_TOKEN)
            .env("LIBERADO_VAPID_PUBLIC_KEY", TEST_VAPID_PUBLIC)
            .env("LIBERADO_VAPID_PRIVATE_KEY", TEST_VAPID_PRIVATE)
            .env("LIBERADO_VAPID_SUBJECT", "mailto:e2e@example.com")
            .env("RUST_LOG", "warn,liberado_server=info,liberado_mcp=info")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr_file));

        for (k, v) in extra_env {
            cmd.env(k, v);
        }

        if let Some(dist) = webui_dist_dir() {
            cmd.env("LIBERADO_WEBUI_DIST", dist);
        }

        let child = cmd.spawn().expect("spawn liberado serve");
        let mut daemon = Self {
            _root: root,
            vault_dir,
            data_dir,
            config_dir,
            stderr_log,
            origin: format!("http://127.0.0.1:{port}"),
            child,
            mock_llm,
            evidence_dir: evidence_dir.map(Path::to_path_buf),
        };
        daemon.wait_until_healthy().await;
        daemon
    }

    async fn wait_until_healthy(&mut self) {
        let client = Client::new();
        let deadline = Instant::now() + Duration::from_secs(20);
        let url = format!("{}/api/health", self.origin);
        while Instant::now() < deadline {
            if let Ok(Some(status)) = self.child.try_wait() {
                let stderr = std::fs::read_to_string(&self.stderr_log).unwrap_or_default();
                panic!("liberado exited early ({status}):\n{stderr}");
            }
            if let Ok(resp) = client.get(&url).send().await
                && resp.status() == StatusCode::OK
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let stderr = std::fs::read_to_string(&self.stderr_log).unwrap_or_default();
        panic!("liberado did not become healthy at {url} within 20s:\n{stderr}");
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.origin, path)
    }

    fn db_path(&self) -> PathBuf {
        self.data_dir.join(liberado_outbox::DB_FILE)
    }

    fn stderr_contents(&self) -> String {
        std::fs::read_to_string(&self.stderr_log).unwrap_or_default()
    }
}

fn seed_vault_and_sessions(vault_dir: &Path, data_dir: &Path) {
    std::fs::write(vault_dir.join("Tasks/Inbox.md"), "- [ ] Call dentist\n").unwrap();
    let conv_id = "01JVAAAAAAAAAAAAAAAAAAAAAA";
    let node_id = "01JVAAAAAAAAAAAAAAAAAAAAB1";
    let header = json!({
        "kind": "header",
        "id": conv_id,
        "title": SEED_TITLE,
        "parent_conversation": null,
        "spawned_by": null,
        "created_at": "2026-11-01T00:00:00Z"
    });
    let node = json!({
        "kind": "node",
        "id": node_id,
        "parent_id": null,
        "conversation_id": conv_id,
        "author": "user",
        "created_at": "2026-11-01T00:01:00Z",
        "message": {
            "role": "user",
            "content": format!("Please remember {SEED_NEEDLE} for later."),
            "tool_calls": [],
            "tool_call_id": null
        }
    });
    std::fs::write(
        data_dir.join("sessions").join(format!("{conv_id}.jsonl")),
        format!("{header}\n{node}\n"),
    )
    .unwrap();
}

fn reserve_loopback_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .unwrap()
        .to_path_buf()
}

fn resolve_chat_search_mcp_bin() -> PathBuf {
    let liberado_bin = PathBuf::from(env!("CARGO_BIN_EXE_liberado"));
    let sibling = liberado_bin.parent().unwrap().join(format!(
        "liberado-chat-search-mcp{}",
        std::env::consts::EXE_SUFFIX
    ));
    if sibling.is_file() {
        return sibling;
    }
    let status = Command::new("cargo")
        .args(["build", "--locked", "--bin", "liberado-chat-search-mcp"])
        .current_dir(workspace_root())
        .status()
        .expect("invoke cargo build for liberado-chat-search-mcp");
    assert!(
        status.success() && sibling.is_file(),
        "failed to build liberado-chat-search-mcp at {}",
        sibling.display()
    );
    sibling
}

fn toml_str(value: &str) -> String {
    serde_json::to_string(value).unwrap()
}

fn write_config_files(
    config_dir: &Path,
    vault_dir: &Path,
    port: u16,
    mock_base_url: &str,
    mcp_bin: &Path,
) {
    let topology = format!(
        "vault_path = {}\n\
         provider = \"e2e-mock\"\n\
         completions = true\n\n\
         [api]\n\
         bind = \"127.0.0.1:{port}\"\n\
         human = {{ env = \"LIBERADO_E2E_HUMAN_TOKEN\" }}\n\n\
         [[api.clients]]\n\
         name = \"e2e-agent\"\n\
         token = {{ env = \"LIBERADO_E2E_AGENT_TOKEN\" }}\n\n\
         [[providers]]\n\
         name = \"e2e-mock\"\n\
         base_url = {}\n\
         default_model = \"e2e-mock-model\"\n\
         api_key_env = \"LIBERADO_E2E_PROVIDER_KEY\"\n\n\
         [[mcps]]\n\
         name = \"chat-search\"\n\
         description = \"Search conversation history\"\n\
         consequence = \"read_only\"\n\
         transport = {{ kind = \"stdio\", command = {}, args = [] }}\n",
        toml_str(&vault_dir.to_string_lossy()),
        toml_str(mock_base_url),
        toml_str(&mcp_bin.to_string_lossy()),
    );
    let policy = r#"[[zones]]
zone = "tasks"
write_class = "agent_writable"

[[grants]]
component = "main-agent"
capabilities = [
    { Read = { Vault = "tasks" } },
    { Write = { Vault = "tasks" } },
    { ExecuteMcp = "chat-search" },
]

[[grants]]
component = "dispatcher"
capabilities = [
    { Read = { Vault = "tasks" } },
    { ExecuteMcp = "chat-search" },
]

[[grants]]
component = "life"
capabilities = [
    { Read = { Vault = "tasks" } },
    { Write = { Vault = "tasks" } },
]
"#;
    std::fs::write(config_dir.join("topology.toml"), topology).unwrap();
    std::fs::write(config_dir.join("policy.toml"), policy).unwrap();
}

fn webui_dist_dir() -> Option<PathBuf> {
    let path = workspace_root().join("target/dx/liberado-webui/release/web/public");
    path.join("index.html").is_file().then_some(path)
}

fn detect_chrome_bin() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("CHROME_BIN") {
        let p = PathBuf::from(explicit);
        return p.is_file().then_some(p);
    }
    let candidates: &[&str] = if cfg!(windows) {
        &[
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        ]
    } else {
        &[
            "/usr/bin/google-chrome",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
        ]
    };
    candidates.iter().map(PathBuf::from).find(|p| p.is_file())
}

fn parse_cookie_pair(headers: &reqwest::header::HeaderMap, name: &str) -> Option<String> {
    headers.get_all(SET_COOKIE).iter().find_map(|raw| {
        let s = raw.to_str().ok()?;
        let first = s.split(';').next()?.trim();
        let (k, v) = first.split_once('=')?;
        (k == name && !v.is_empty()).then(|| v.to_string())
    })
}

// ── Scenario phases ──────────────────────────────────────────────────────────

async fn assert_auth_and_csrf_bands(client: &Client, daemon: &LiveDaemon) {
    let (cookie_header, csrf_cookie) = assert_unauth_and_login_cookies(client, daemon).await;
    assert_csrf_and_agent_bands(client, daemon, &cookie_header, &csrf_cookie).await;
    assert_logout_revokes_cookie(client, daemon, &cookie_header, &csrf_cookie).await;
}

async fn assert_unauth_and_login_cookies(client: &Client, daemon: &LiveDaemon) -> (String, String) {
    let health: Value = client
        .get(daemon.url("/api/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["ok"], true);

    for path in ["/api/status", "/api/outbox"] {
        assert_eq!(
            client.get(daemon.url(path)).send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
    }

    let bad_login = client
        .post(daemon.url("/api/auth/login"))
        .json(&json!({ "token": "wrong-token-00000000" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_login.status(), StatusCode::UNAUTHORIZED);

    let login = client
        .post(daemon.url("/api/auth/login"))
        .json(&json!({ "token": HUMAN_TOKEN }))
        .send()
        .await
        .unwrap();
    assert_eq!(login.status(), StatusCode::OK);
    let session_cookie = parse_cookie_pair(login.headers(), "liberado_session")
        .expect("login must set liberado_session cookie");
    let csrf_cookie = parse_cookie_pair(login.headers(), "liberado_csrf")
        .expect("login must set liberado_csrf cookie");
    let cookie_header = format!("liberado_session={session_cookie}; liberado_csrf={csrf_cookie}");

    let session_info: Value = client
        .get(daemon.url("/api/auth/session"))
        .header(COOKIE, &cookie_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(session_info["authenticated"], true);
    assert_eq!(session_info["method"], "token");

    let status_body: Value = client
        .get(daemon.url("/api/status"))
        .header(COOKIE, &cookie_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status_body["running"], true);
    (cookie_header, csrf_cookie)
}

async fn assert_csrf_and_agent_bands(
    client: &Client,
    daemon: &LiveDaemon,
    cookie_header: &str,
    csrf_cookie: &str,
) {
    let no_csrf = client
        .post(daemon.url("/api/chat-projects"))
        .header(COOKIE, cookie_header)
        .json(&json!({ "name": "Blocked Without CSRF" }))
        .send()
        .await
        .unwrap();
    assert_eq!(no_csrf.status(), StatusCode::FORBIDDEN);

    let with_csrf = client
        .post(daemon.url("/api/chat-projects"))
        .header(COOKIE, cookie_header)
        .header("x-liberado-csrf", csrf_cookie)
        .json(&json!({ "name": "E2E Auth Project" }))
        .send()
        .await
        .unwrap();
    assert_eq!(with_csrf.status(), StatusCode::CREATED);

    // Client bearer token accesses normal API routes, but is refused on owner-only routes.
    let agent_status = client
        .get(daemon.url("/api/status"))
        .header(AUTHORIZATION, format!("Bearer {AGENT_TOKEN}"))
        .send()
        .await
        .unwrap();
    assert_eq!(agent_status.status(), StatusCode::OK);
    let agent_outbox = client
        .get(daemon.url("/api/outbox"))
        .header(AUTHORIZATION, format!("Bearer {AGENT_TOKEN}"))
        .send()
        .await
        .unwrap();
    assert_eq!(agent_outbox.status(), StatusCode::FORBIDDEN);
}

async fn assert_logout_revokes_cookie(
    client: &Client,
    daemon: &LiveDaemon,
    cookie_header: &str,
    csrf_cookie: &str,
) {
    let logout = client
        .post(daemon.url("/api/auth/logout"))
        .header(COOKIE, cookie_header)
        .header("x-liberado-csrf", csrf_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(logout.status(), StatusCode::OK);
    assert_eq!(
        client
            .get(daemon.url("/api/status"))
            .header(COOKIE, cookie_header)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
}

async fn assert_outbox_and_reminder_routes(client: &Client, daemon: &LiveDaemon) {
    let owner = format!("Bearer {HUMAN_TOKEN}");
    let push_status: Value = client
        .get(daemon.url("/api/push/status"))
        .header(AUTHORIZATION, &owner)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(push_status["vapid_configured"], true);
    assert_eq!(push_status["subscription_count"], 0);

    let endpoint = "https://fcm.googleapis.com/e2e-real-sub";
    let sub_resp = client
        .post(daemon.url("/api/push/subscriptions"))
        .header(AUTHORIZATION, &owner)
        .json(&json!({
            "endpoint": endpoint,
            "keys": {
                "p256dh": "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4",
                "auth": "BTBZMqHH6r4Tts7J_aSIgg"
            },
            "label": "E2E Phone"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(sub_resp.status(), StatusCode::OK);

    let test_push = client
        .post(daemon.url("/api/push/test"))
        .header(AUTHORIZATION, &owner)
        .json(&json!({ "endpoint": endpoint }))
        .send()
        .await
        .unwrap();
    assert_eq!(test_push.status(), StatusCode::OK);

    let outbox_rows: Value = client
        .get(daemon.url("/api/outbox"))
        .header(AUTHORIZATION, &owner)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        outbox_rows.as_array().is_some_and(|rows| !rows.is_empty()),
        "expected queued test push row in /api/outbox, got {outbox_rows}"
    );

    // Seed two real vault-backed task_due rows into the daemon's temp liberado.db to exercise
    // real GET /api/outbox/{id}, POST /snooze, and POST /complete -> real Obsidian file mutation.
    let outbox = Outbox::open(&daemon.db_path()).unwrap();
    let now = UtcStamp::now();
    let snooze_id = seed_task_due_row(&outbox, "e2e/task/snooze", now);
    let complete_id = seed_task_due_row(&outbox, "e2e/task/complete", now);

    let detail: Value = client
        .get(daemon.url(&format!("/api/outbox/{snooze_id}")))
        .header(AUTHORIZATION, &owner)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail["kind"], TASK_DUE);
    assert!(
        detail["obsidian_url"]
            .as_str()
            .is_some_and(|u| u.starts_with("obsidian://open?"))
    );

    let snooze_resp = client
        .post(daemon.url(&format!("/api/outbox/{snooze_id}/snooze")))
        .header(AUTHORIZATION, &owner)
        .json(&json!({ "minutes": 15 }))
        .send()
        .await
        .unwrap();
    assert_eq!(snooze_resp.status(), StatusCode::NO_CONTENT);

    let complete_resp = client
        .post(daemon.url(&format!("/api/outbox/{complete_id}/complete")))
        .header(AUTHORIZATION, &owner)
        .send()
        .await
        .unwrap();
    assert_eq!(complete_resp.status(), StatusCode::NO_CONTENT);

    let note_after = std::fs::read_to_string(daemon.vault_dir.join("Tasks/Inbox.md")).unwrap();
    assert!(
        note_after.contains("- [x] Call dentist"),
        "expected vault note checked off on disk, got:\n{note_after}"
    );

    let del_sub = client
        .delete(daemon.url("/api/push/subscriptions"))
        .header(AUTHORIZATION, &owner)
        .json(&json!({ "endpoint": endpoint }))
        .send()
        .await
        .unwrap();
    assert_eq!(del_sub.status(), StatusCode::OK);
}

fn seed_task_due_row(outbox: &Outbox, key: &str, now: UtcStamp) -> i64 {
    let outcome = outbox
        .enqueue(
            &NewReminder {
                idempotency_key: key.into(),
                channel: "webpush".into(),
                target: "sub:1".into(),
                title: "Due now: Call dentist".into(),
                body: "Tasks/Inbox.md".into(),
                due_at: now,
                catch_up: false,
                kind: Some(TASK_DUE.into()),
                source: Some(OutboxSource::VaultNote {
                    path: "Tasks/Inbox.md".into(),
                    label: "due".into(),
                    text: "Call dentist".into(),
                }),
            },
            now,
        )
        .unwrap();
    match outcome {
        liberado_outbox::EnqueueOutcome::Inserted(id) => id,
        other => panic!("expected Inserted row for {key}, got {other:?}"),
    }
}

async fn assert_real_mcp_tool_call(client: &Client, daemon: &LiveDaemon) {
    let owner = format!("Bearer {HUMAN_TOKEN}");
    let catalog: Value = client
        .get(daemon.url("/api/catalog"))
        .header(AUTHORIZATION, &owner)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        catalog["mcps"]
            .as_array()
            .is_some_and(|mcps| mcps.iter().any(|m| m["name"] == "chat-search")),
        "expected chat-search MCP in /api/catalog, got {catalog}\nstderr:\n{}",
        daemon.stderr_contents()
    );

    let resp = client
        .post(daemon.url("/api/chat"))
        .header(AUTHORIZATION, &owner)
        .json(&json!({ "message": "search-mcp-probe" }))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "chat turn failed: {body}\nstderr:\n{}",
        daemon.stderr_contents()
    );
    let reply = body["reply"].as_str().unwrap_or_default();
    assert!(
        reply.contains(&format!("MCP-VERIFIED: found {SEED_NEEDLE}")),
        "expected verified stdio MCP reply, got {reply:?}\nllm requests: {:?}\nstderr:\n{}",
        daemon.mock_llm.requests.lock().unwrap(),
        daemon.stderr_contents()
    );
    assert!(
        daemon.mock_llm.requests.lock().unwrap().len() >= 2,
        "expected at least 2 LLM turns (tool call + final answer)"
    );
}

fn require_webui() -> bool {
    std::env::var("LIBERADO_E2E_REQUIRE_WEBUI")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

async fn assert_live_webui_if_available(client: &Client, daemon: &LiveDaemon, run: &Artifact) {
    let mut phase = run.phase("live_webui");
    let require = require_webui();
    let Some(dist) = webui_dist_dir() else {
        let reason = "release WebUI bundle is missing (run `dx build -r -p liberado-webui --web`)";
        phase.skip();
        run.note_webui(json!({ "status": "skipped", "reason": reason }));
        assert!(!require, "LIBERADO_E2E_REQUIRE_WEBUI=1 but {reason}");
        eprintln!("live_e2e: WARNING — headless WebUI phase skipped: {reason}");
        return;
    };
    let Some(chrome) = detect_chrome_bin() else {
        let reason = "Chrome/Edge was not found (set CHROME_BIN)";
        phase.skip();
        run.note_webui(json!({
            "status": "skipped",
            "reason": reason,
            "bundle": dist.display().to_string(),
        }));
        assert!(!require, "LIBERADO_E2E_REQUIRE_WEBUI=1 but {reason}");
        eprintln!("live_e2e: WARNING — headless WebUI phase skipped: {reason}");
        return;
    };

    let webui_dir = run.dir().join("webui");
    std::fs::create_dir_all(&webui_dir).unwrap();
    let output = Command::new("node")
        .arg(workspace_root().join("scripts/webui-smoke.js"))
        .arg("--live-origin")
        .arg(&daemon.origin)
        .arg("--token")
        .arg(HUMAN_TOKEN)
        .arg("--chrome")
        .arg(&chrome)
        .arg("--artifact-dir")
        .arg(&webui_dir)
        .current_dir(workspace_root())
        .output()
        .expect("spawn node scripts/webui-smoke.js --live-origin");
    let _ = std::fs::write(webui_dir.join("smoke.stdout.log"), &output.stdout);
    let _ = std::fs::write(webui_dir.join("smoke.stderr.log"), &output.stderr);
    run.note_webui(json!({
        "status": if output.status.success() { "ran" } else { "failed" },
        "bundle": dist.display().to_string(),
        "chrome": chrome.display().to_string(),
        "exit": output.status.to_string(),
    }));
    assert!(
        output.status.success(),
        "live WebUI smoke failed ({}):\nstdout:\n{}\nstderr:\n{}\ndaemon stderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        daemon.stderr_contents()
    );

    let owner = format!("Bearer {HUMAN_TOKEN}");
    let projects: Value = client
        .get(daemon.url("/api/chat-projects"))
        .header(AUTHORIZATION, &owner)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        projects["projects"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|r| r["name"] == "Live E2E Project")),
        "expected WebUI-created project to persist in live daemon, got {projects}"
    );
}

fn ensure_sibling_bin(name: &str) -> PathBuf {
    let exe_name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    let liberado = PathBuf::from(env!("CARGO_BIN_EXE_liberado"));
    let sibling = liberado.parent().unwrap().join(exe_name);
    if sibling.is_file() {
        return sibling;
    }
    let status = Command::new("cargo")
        .args(["build", "--locked", "--bin", name])
        .current_dir(workspace_root())
        .status()
        .unwrap_or_else(|e| panic!("invoke cargo build for {name}: {e}"));
    assert!(
        status.success() && sibling.is_file(),
        "failed to build {name} at {}",
        sibling.display()
    );
    sibling
}

async fn post_life_mcp(client: &Client, daemon: &LiveDaemon, body: Value) -> Value {
    let agent = format!("Bearer {AGENT_TOKEN}");
    let resp = client
        .post(daemon.url("/mcp/life"))
        .header(AUTHORIZATION, &agent)
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    resp.json().await.unwrap()
}

async fn assert_life_http_mcp_five_domains(client: &Client, daemon: &LiveDaemon) -> String {
    let init = post_life_mcp(
        client,
        daemon,
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
    )
    .await;
    assert_eq!(init["result"]["serverInfo"]["name"], "liberado-life");

    let list = post_life_mcp(
        client,
        daemon,
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    )
    .await;
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 21);

    // 1) Task create + snooze via Streamable HTTP MCP.
    let task_res = post_life_mcp(
        client,
        daemon,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "life_create_task",
                "arguments": {
                    "text": "Review live MCP task",
                    "due_date": "2026-12-01",
                    "idempotency_key": "e2e-life-task"
                }
            }
        }),
    )
    .await;
    assert_eq!(task_res["result"]["isError"], false);
    let task_id = task_res["result"]["structuredContent"]["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // 2) Durable reminder via Streamable HTTP MCP.
    let rem_res = post_life_mcp(
        client,
        daemon,
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "life_create_reminder",
                "arguments": {
                    "title": "Evening stretch",
                    "due_at": "2026-12-01T23:00:00Z",
                    "channel": "telegram",
                    "idempotency_key": "e2e-life-rem"
                }
            }
        }),
    )
    .await;
    assert_eq!(rem_res["result"]["isError"], false);

    // 3) Habit check-in, 4) Event create, 5) Daily note append.
    for (id, name, arguments) in [
        (
            5,
            "life_checkin_habit",
            json!({"habit": "Hydrate", "date": "2026-11-29", "note": "2L"}),
        ),
        (
            6,
            "life_create_event",
            json!({"title": "Team Sync", "date": "2026-12-02", "start_time": "10:00"}),
        ),
        (
            7,
            "life_append_daily_note",
            json!({"text": "- Verified live MCP", "date": "2026-11-29", "heading": "Notes", "idempotency_key": "e2e-daily-1"}),
        ),
    ] {
        let out = post_life_mcp(
            client,
            daemon,
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": { "name": name, "arguments": arguments }
            }),
        )
        .await;
        assert_eq!(out["result"]["isError"], false, "{name} failed: {out}");
    }

    task_id
}

fn assert_life_stdio_mcp_bridge(daemon: &LiveDaemon, expected_task_id: &str) {
    use std::io::{BufRead, BufReader, Write};

    let bin = ensure_sibling_bin("liberado-life-mcp");
    let mut child = Command::new(&bin)
        .env("LIBERADO_SERVER", &daemon.origin)
        .env("LIBERADO_API_TOKEN", AGENT_TOKEN)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn liberado-life-mcp");

    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);

    let init = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "live-e2e", "version": "0.1.0" }
        }
    });
    writeln!(stdin, "{init}").unwrap();
    stdin.flush().unwrap();
    let mut line = String::new();
    let n = reader.read_line(&mut line).unwrap();
    assert!(n > 0, "expected initialize response from liberado-life-mcp");
    let init_resp: Value = serde_json::from_str(line.trim()).unwrap();
    assert_eq!(init_resp["id"], 1, "unexpected init_resp: {init_resp}");
    assert_eq!(
        init_resp["result"]["serverInfo"]["name"], "liberado-life",
        "unexpected init_resp: {init_resp}"
    );
    line.clear();

    writeln!(
        stdin,
        "{}",
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
    )
    .unwrap();
    writeln!(
        stdin,
        "{}",
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": "life_list_tasks", "arguments": { "status": "open" } }
        })
    )
    .unwrap();
    stdin.flush().unwrap();
    let n2 = reader.read_line(&mut line).unwrap();
    assert!(n2 > 0, "expected stdio life_list_tasks response");
    let tasks_resp: Value = serde_json::from_str(line.trim()).unwrap();
    line.clear();

    writeln!(
        stdin,
        "{}",
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "life_read_daily_note", "arguments": { "date": "2026-11-29" } }
        })
    )
    .unwrap();
    stdin.flush().unwrap();
    let n3 = reader.read_line(&mut line).unwrap();
    assert!(n3 > 0, "expected stdio life_read_daily_note response");
    let daily_resp: Value = serde_json::from_str(line.trim()).unwrap();
    drop(stdin);
    let _ = child.wait();

    assert_eq!(tasks_resp["id"], 2, "unexpected tasks_resp: {tasks_resp}");
    let tasks_text = tasks_resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(
        tasks_text.contains(expected_task_id),
        "stdio bridge did not see HTTP-MCP created task {expected_task_id}: resp={tasks_resp}"
    );

    assert_eq!(daily_resp["id"], 3, "unexpected daily_resp: {daily_resp}");
    let daily_text = daily_resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(
        daily_text.contains("Verified live MCP"),
        "stdio bridge did not see HTTP-MCP daily note append: {daily_text}"
    );
}

#[tokio::test]
async fn live_daemon_http_auth_outbox_mcp_and_webui_e2e() {
    let run = Artifact::begin("live_daemon_http_auth_outbox_mcp_and_webui_e2e");
    let daemon_dir = run.dir().join("daemon");
    let daemon = LiveDaemon::start(Some(&daemon_dir)).await;
    let client = Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();

    {
        let _phase = run.phase("auth_and_csrf_bands");
        assert_auth_and_csrf_bands(&client, &daemon).await;
    }
    {
        let _phase = run.phase("outbox_and_reminder_routes");
        assert_outbox_and_reminder_routes(&client, &daemon).await;
    }
    {
        let _phase = run.phase("real_mcp_tool_call");
        assert_real_mcp_tool_call(&client, &daemon).await;
    }
    let life_task_id = {
        let _phase = run.phase("life_http_mcp_five_domains");
        assert_life_http_mcp_five_domains(&client, &daemon).await
    };
    {
        let _phase = run.phase("life_stdio_mcp_bridge");
        assert_life_stdio_mcp_bridge(&daemon, &life_task_id);
    }
    // This phase opens and closes itself: it must be able to report a skip.
    assert_live_webui_if_available(&client, &daemon, &run).await;
}

// ── L3: Readiness probe, doctor red on revoked Telegram, backup/restore/boot, export ─

struct MockTelegram {
    addr: String,
    status: Arc<std::sync::atomic::AtomicU16>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MockTelegram {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl MockTelegram {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let status = Arc::new(std::sync::atomic::AtomicU16::new(200));
        let status_clone = Arc::clone(&status);
        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let code = status_clone.load(std::sync::atomic::Ordering::Relaxed);
                tokio::spawn(async move {
                    if let Ok((_method, _path, _body)) = read_http_request(&mut stream).await {
                        let body = if code == 200 {
                            json!({ "ok": true, "result": { "id": 1, "is_bot": true, "username": "e2e_bot" } })
                        } else {
                            json!({ "ok": false, "error_code": code, "description": "Unauthorized" })
                        };
                        let _ = write_json_response(&mut stream, code, &body).await;
                    }
                });
            }
        });
        Self { addr, status, task }
    }

    fn api_base(&self) -> String {
        format!("http://{}/bot", self.addr)
    }

    fn set_status(&self, code: u16) {
        self.status
            .store(code, std::sync::atomic::Ordering::Relaxed);
    }
}

#[tokio::test]
async fn live_daemon_readiness_and_doctor_red_on_revoked_telegram() {
    let run = Artifact::begin("live_daemon_readiness_and_doctor_red_on_revoked_telegram");
    let daemon_dir = run.dir().join("daemon");
    let tg = MockTelegram::start().await;
    let extra_env = vec![
        ("LIBERADO_TELEGRAM_BOT_TOKEN", "e2e-tg-token-secret".into()),
        ("LIBERADO_TELEGRAM_CHAT_ID", "123456".into()),
        ("LIBERADO_TELEGRAM_API_BASE", tg.api_base()),
    ];
    let daemon = LiveDaemon::start_with_env(&extra_env, Some(&daemon_dir)).await;
    let client = Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();

    {
        let _phase = run.phase("readiness_and_doctor_green");
        // Wait briefly for watcher_active to flip true after boot.
        let mut ready_status = StatusCode::SERVICE_UNAVAILABLE;
        let mut ready_body = Value::Null;
        for _ in 0..30 {
            let resp = client
                .get(daemon.url("/api/health/ready"))
                .send()
                .await
                .unwrap();
            ready_status = resp.status();
            ready_body = resp.json().await.unwrap();
            if ready_status == StatusCode::OK {
                break;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        assert_eq!(
            ready_status,
            StatusCode::OK,
            "expected /api/health/ready 200 when Telegram getMe succeeds, got {ready_body}"
        );
        assert_eq!(ready_body["ready"], json!(true));

        // `liberado doctor` exits 0 when everything is healthy.
        let doc_ok = tokio::process::Command::new(env!("CARGO_BIN_EXE_liberado"))
            .args(["doctor", "--json", "--server", &daemon.origin])
            .env("LIBERADO_CONFIG_DIR", &daemon.config_dir)
            .env("LIBERADO_DATA_DIR", &daemon.data_dir)
            .env("LIBERADO_E2E_PROVIDER_KEY", PROVIDER_KEY)
            .env("LIBERADO_E2E_HUMAN_TOKEN", HUMAN_TOKEN)
            .env("LIBERADO_E2E_AGENT_TOKEN", AGENT_TOKEN)
            .env("LIBERADO_TELEGRAM_BOT_TOKEN", "e2e-tg-token-secret")
            .env("LIBERADO_TELEGRAM_CHAT_ID", "123456")
            .env("LIBERADO_TELEGRAM_API_BASE", tg.api_base())
            .output()
            .await
            .expect("run liberado doctor");
        assert!(
            doc_ok.status.success(),
            "expected doctor 0, stdout={} stderr={}",
            String::from_utf8_lossy(&doc_ok.stdout),
            String::from_utf8_lossy(&doc_ok.stderr)
        );
    }

    {
        let _phase = run.phase("readiness_and_doctor_red_on_revoked_token");
        // Revoke Telegram token (mock returns 401): readiness must return 503 and doctor must fail.
        tg.set_status(401);
        let revoked_resp = client
            .get(daemon.url("/api/health/ready"))
            .send()
            .await
            .unwrap();
        assert_eq!(revoked_resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        let revoked_body: Value = revoked_resp.json().await.unwrap();
        assert_eq!(revoked_body["ready"], json!(false));
        let tg_check = revoked_body["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "telegram")
            .expect("telegram check present");
        assert_eq!(tg_check["ok"], json!(false));

        let doc_red = tokio::process::Command::new(env!("CARGO_BIN_EXE_liberado"))
            .args(["doctor", "--json", "--server", &daemon.origin])
            .env("LIBERADO_CONFIG_DIR", &daemon.config_dir)
            .env("LIBERADO_DATA_DIR", &daemon.data_dir)
            .env("LIBERADO_E2E_PROVIDER_KEY", PROVIDER_KEY)
            .env("LIBERADO_E2E_HUMAN_TOKEN", HUMAN_TOKEN)
            .env("LIBERADO_E2E_AGENT_TOKEN", AGENT_TOKEN)
            .env("LIBERADO_TELEGRAM_BOT_TOKEN", "e2e-tg-token-secret")
            .env("LIBERADO_TELEGRAM_CHAT_ID", "123456")
            .env("LIBERADO_TELEGRAM_API_BASE", tg.api_base())
            .output()
            .await
            .expect("run liberado doctor on revoked token");
        assert!(
            !doc_red.status.success(),
            "doctor MUST exit non-zero when Telegram token is revoked: stdout={}",
            String::from_utf8_lossy(&doc_red.stdout)
        );
        let doc_stdout = String::from_utf8_lossy(&doc_red.stdout);
        assert!(
            !doc_stdout.contains("e2e-tg-token-secret"),
            "doctor output must never leak bot token"
        );
    }
}

#[tokio::test]
async fn live_daemon_backup_restore_and_boot_plus_export() {
    let run = Artifact::begin("live_daemon_backup_restore_and_boot_plus_export");
    let daemon_dir = run.dir().join("daemon");
    let mut daemon = LiveDaemon::start(Some(&daemon_dir)).await;
    let client = Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    let snap_dir = tempfile::tempdir().unwrap();
    let export_dir = tempfile::tempdir().unwrap();
    let restored_data = tempfile::tempdir().unwrap();

    {
        let _phase = run.phase("backup_and_export");
        // Initialize vault as a real git repo (with identity so CI passes) and add a proposal note.
        let git_ok = Command::new("git")
            .args(["-C", daemon.vault_dir.to_str().unwrap(), "init"])
            .output()
            .unwrap()
            .status
            .success();
        assert!(git_ok, "git init failed");
        std::fs::create_dir_all(daemon.vault_dir.join("proposals")).unwrap();
        std::fs::write(
        daemon.vault_dir.join("proposals/prop-e2e.md"),
        "---\nstatus: pending\ncreated_at: 2026-11-29T15:00:00Z\ntitle: E2E Proposal\n---\nDetails\n",
    )
    .unwrap();
        assert!(
            Command::new("git")
                .args([
                    "-C",
                    daemon.vault_dir.to_str().unwrap(),
                    "-c",
                    "user.name=E2E",
                    "-c",
                    "user.email=e2e@example.com",
                    "add",
                    ".",
                ])
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args([
                    "-C",
                    daemon.vault_dir.to_str().unwrap(),
                    "-c",
                    "user.name=E2E",
                    "-c",
                    "user.email=e2e@example.com",
                    "commit",
                    "-m",
                    "seed vault",
                ])
                .output()
                .unwrap()
                .status
                .success()
        );

        // Create live data in the running daemon: a reminder in liberado.db via /api/life/reminders.
        let rem_resp = client
            .post(daemon.url("/api/life/reminders"))
            .header(AUTHORIZATION, format!("Bearer {HUMAN_TOKEN}"))
            .json(&json!({
                "title": "Backup Restore Sentinel",
                "body": "Must survive restore and reboot",
                "due_at": "2026-12-01T15:00:00Z",
                "channel": "telegram"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(rem_resp.status(), StatusCode::CREATED);

        // Run `liberado backup` while the daemon holds liberado.db open in WAL mode!
        let backup_out = Command::new(env!("CARGO_BIN_EXE_liberado"))
            .args([
                "backup",
                snap_dir.path().to_str().unwrap(),
                "--data-dir",
                daemon.data_dir.to_str().unwrap(),
                "--vault",
                daemon.vault_dir.to_str().unwrap(),
            ])
            .output()
            .expect("run liberado backup");
        assert!(
            backup_out.status.success(),
            "backup failed: {}",
            String::from_utf8_lossy(&backup_out.stderr)
        );
        let manifest: Value = serde_json::from_str(
            &std::fs::read_to_string(snap_dir.path().join("manifest.json")).unwrap(),
        )
        .unwrap();
        assert!(
            manifest["vault_git"]["head_sha"]
                .as_str()
                .is_some_and(|s| s.len() >= 40),
            "expected vault git HEAD SHA in manifest: {manifest}"
        );

        // Run `liberado export` and verify Markdown conversations + CSV exports.
        let export_out = Command::new(env!("CARGO_BIN_EXE_liberado"))
            .args([
                "export",
                export_dir.path().to_str().unwrap(),
                "--data-dir",
                daemon.data_dir.to_str().unwrap(),
                "--vault",
                daemon.vault_dir.to_str().unwrap(),
            ])
            .output()
            .expect("run liberado export");
        assert!(
            export_out.status.success(),
            "export failed: {}",
            String::from_utf8_lossy(&export_out.stderr)
        );
        let exported_conv = std::fs::read_to_string(
            export_dir
                .path()
                .join("conversations/01JVAAAAAAAAAAAAAAAAAAAAAA.md"),
        )
        .unwrap();
        assert!(exported_conv.contains(SEED_TITLE));
        assert!(exported_conv.contains(SEED_NEEDLE));
        let approvals_csv =
            std::fs::read_to_string(export_dir.path().join("approvals.csv")).unwrap();
        assert!(approvals_csv.contains("prop-e2e,pending"));
        let outbox_csv = std::fs::read_to_string(export_dir.path().join("outbox.csv")).unwrap();
        assert!(outbox_csv.contains("Backup Restore Sentinel"));
    }

    {
        let _phase = run.phase("restore_and_reboot");
        // Stop the first daemon, restore into a brand-new data directory, and boot a fresh daemon!
        let vault_dir_copy = daemon.vault_dir.clone();
        let _ = daemon.child.kill();
        let _ = daemon.child.wait();

        let restore_out = Command::new(env!("CARGO_BIN_EXE_liberado"))
            .args([
                "restore",
                snap_dir.path().to_str().unwrap(),
                "--data-dir",
                restored_data.path().to_str().unwrap(),
            ])
            .output()
            .expect("run liberado restore");
        assert!(
            restore_out.status.success(),
            "restore failed: {}",
            String::from_utf8_lossy(&restore_out.stderr)
        );

        let restored_dir = run.dir().join("restored-daemon");
        let rebooted = LiveDaemon::start_restored(
            vault_dir_copy,
            restored_data.path().to_path_buf(),
            Some(&restored_dir),
        )
        .await;
        let list_rem = client
            .get(rebooted.url("/api/life/reminders"))
            .header(AUTHORIZATION, format!("Bearer {HUMAN_TOKEN}"))
            .send()
            .await
            .unwrap();
        assert_eq!(list_rem.status(), StatusCode::OK);
        let rem_json: Value = list_rem.json().await.unwrap();
        assert!(
            rem_json.to_string().contains("Backup Restore Sentinel"),
            "restored daemon lost backed-up reminder: {rem_json}"
        );
        let list_convs = client
            .get(rebooted.url("/api/conversations"))
            .header(AUTHORIZATION, format!("Bearer {HUMAN_TOKEN}"))
            .send()
            .await
            .unwrap();
        assert_eq!(list_convs.status(), StatusCode::OK);
        let convs_json: Value = list_convs.json().await.unwrap();
        assert!(
            convs_json.to_string().contains(SEED_TITLE),
            "restored daemon lost backed-up conversation: {convs_json}"
        );
    }
}
