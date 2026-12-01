//! The stdio bridge must answer a request that arrives in two writes.
//!
//! The bridge reads its input with the MCP stdio transport. A client that
//! writes a request in two parts leaves the transport waiting for the rest of
//! the line, and a handler response that arrives in that window used to cancel
//! the half-read line. The bytes the cancelled read had already taken from the
//! pipe were discarded with it, so the bridge answered with a JSON-RPC parse
//! error instead of the tool result.
//!
//! The test drives the real `liberado-life-mcp` binary over a pipe with a
//! slow daemon behind it, so the tool response lands exactly while the bridge
//! waits for the rest of the line.

use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, Command};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// How long the daemon behind the bridge takes to answer a task list.
const DAEMON_DELAY: Duration = Duration::from_millis(1200);

#[tokio::test]
async fn the_stdio_bridge_answers_a_request_written_in_two_parts() {
    let daemon = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/life/tasks"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(DAEMON_DELAY)
                .set_body_json(json!([{ "id": "lib-12345678", "text": "Walk dog" }])),
        )
        .mount(&daemon)
        .await;

    let mut child = Command::new(env!("CARGO_BIN_EXE_liberado-life-mcp"))
        .env("LIBERADO_SERVER", daemon.uri())
        .env("LIBERADO_API_TOKEN", "test-token")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn liberado-life-mcp");

    let mut stdin: ChildStdin = child.stdin.take().expect("stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("stdout"));

    // The handshake.
    write_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "framing-test", "version": "0.1.0" }
            }
        }),
    )
    .await;
    let init = read_response(&mut reader).await;
    assert_eq!(init["id"], 1, "unexpected init response: {init}");

    // A tool call that is still running when the next request arrives.
    write_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": "life_list_tasks", "arguments": {} }
        }),
    )
    .await;

    // The next request, written in two parts. The first part has no newline,
    // so the bridge is still waiting for the rest of the line.
    let list = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": { "name": "life_list_tasks", "arguments": { "status": "open" } }
    });
    let list_line = format!("{list}\n");
    let (head, tail) = list_line.split_at(8);
    tokio::time::sleep(Duration::from_millis(200)).await;
    stdin.write_all(head.as_bytes()).await.expect("write head");
    stdin.flush().await.expect("flush head");

    // The slow tool call answers while the bridge waits for the rest of the
    // line. Its response must not cancel the read.
    tokio::time::sleep(DAEMON_DELAY).await;
    stdin.write_all(tail.as_bytes()).await.expect("write tail");
    stdin.flush().await.expect("flush tail");

    // Both requests are answered, and neither answer is a parse error.
    let mut responses = Vec::new();
    while responses.len() < 2 {
        let Some(response) = read_response_timeout(&mut reader).await else {
            break;
        };
        responses.push(response);
    }
    let _ = child.kill().await;
    let _ = child.wait().await;

    for response in &responses {
        assert!(
            response.get("error").is_none(),
            "the bridge reported an error for a request it received whole: {response}"
        );
    }
    assert!(
        responses.iter().any(|response| response["id"] == 2),
        "no response for the first tool call: {responses:?}"
    );
    assert!(
        responses.iter().any(|response| response["id"] == 3),
        "no response for the request that was written in two parts: {responses:?}"
    );
}

/// Write one JSON-RPC message as a line.
async fn write_line(stdin: &mut ChildStdin, message: &Value) {
    let line = format!("{message}\n");
    stdin.write_all(line.as_bytes()).await.expect("write line");
    stdin.flush().await.expect("flush line");
}

/// Read the next JSON-RPC message.
async fn read_response(reader: &mut BufReader<tokio::process::ChildStdout>) -> Value {
    read_response_timeout(reader)
        .await
        .expect("a JSON-RPC response")
}

/// Read the next JSON-RPC message, or `None` when the bridge goes quiet.
async fn read_response_timeout(
    reader: &mut BufReader<tokio::process::ChildStdout>,
) -> Option<Value> {
    let mut line = String::new();
    loop {
        line.clear();
        let read = tokio::time::timeout(Duration::from_secs(20), reader.read_line(&mut line))
            .await
            .ok()?;
        if read.is_err() {
            return None;
        }
        if let Ok(value) = serde_json::from_str::<Value>(line.trim()) {
            return Some(value);
        }
    }
}
