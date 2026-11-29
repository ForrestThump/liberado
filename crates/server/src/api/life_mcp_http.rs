//! Streamable HTTP MCP endpoint (`/mcp/life`) for remote / subscription agents (Claude,
//! Cursor, Codex, Grok Bot) over Tailscale or loopback.
//!
//! Mounted in the authenticated band so every call requires a valid human or per-client bearer
//! token (`[[api.clients]]`). All tool executions dispatch straight into the daemon's single
//! `LifeService` with per-note locks, CAS retries, and principal-attributed `WriteProvenance`.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use liberado_life::{LIFE_MCP_SERVER_NAME, LIFE_MCP_SERVER_VERSION, dispatch_tool, tool_schemas};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::life::provenance_for_principal;
use crate::auth::tokens::Principal;
use crate::state::AppState;

const MCP_PROTOCOL_VERSION: &str = "2025-03-26";
const SESSION_HEADER: &str = "mcp-session-id";

#[derive(Debug, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    #[serde(default)]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// `POST /mcp/life` — Streamable HTTP MCP JSON-RPC 2.0 endpoint.
pub async fn life_mcp_post(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    principal: Option<Extension<Principal>>,
    Json(req): Json<JsonRpcRequest>,
) -> Response {
    if req.jsonrpc != "2.0" {
        return rpc_error(req.id, -32600, "jsonrpc must be \"2.0\"", None);
    }

    // Notifications carry no `id` and expect 202 Accepted with an empty body per Streamable HTTP.
    if req.method.starts_with("notifications/") && req.id.is_none() {
        return StatusCode::ACCEPTED.into_response();
    }

    let session_id = headers
        .get(SESSION_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    match req.method.as_str() {
        "initialize" => {
            let sid = session_id.unwrap_or_else(|| ulid::Ulid::new().to_string());
            let result = json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {
                    "tools": { "listChanged": false }
                },
                "serverInfo": {
                    "name": LIFE_MCP_SERVER_NAME,
                    "version": LIFE_MCP_SERVER_VERSION
                }
            });
            rpc_ok(req.id, result, Some(&sid))
        }
        "ping" => rpc_ok(req.id, json!({}), session_id.as_deref()),
        "tools/list" => rpc_ok(
            req.id,
            json!({ "tools": tool_schemas() }),
            session_id.as_deref(),
        ),
        "tools/call" => {
            handle_tool_call(
                &state,
                req,
                principal.as_ref().map(|e| &e.0),
                session_id.as_deref(),
            )
            .await
        }
        other => rpc_error(
            req.id,
            -32601,
            &format!("method not found: {other}"),
            session_id.as_deref(),
        ),
    }
}

/// `GET /mcp/life` — server does not open unsolicited SSE streams; 405 per Streamable HTTP spec.
pub async fn life_mcp_get() -> StatusCode {
    StatusCode::METHOD_NOT_ALLOWED
}

/// `DELETE /mcp/life` — stateless session teardown.
pub async fn life_mcp_delete() -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn handle_tool_call(
    state: &AppState,
    req: JsonRpcRequest,
    principal: Option<&Principal>,
    session_id: Option<&str>,
) -> Response {
    let Some(life) = state.life.as_deref() else {
        return rpc_error(req.id, -32000, "life service is not available", session_id);
    };
    let Some(tool_name) = req.params.get("name").and_then(Value::as_str) else {
        return rpc_error(req.id, -32602, "missing params.name", session_id);
    };
    let args = req
        .params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let caller = principal.map_or("loopback", Principal::label);
    let prov = provenance_for_principal(principal);
    tracing::info!(
        caller,
        tool = tool_name,
        transport = "http-mcp",
        "mcp_life_tool_call"
    );

    match dispatch_tool(life, tool_name, args, &prov).await {
        Ok(value) => {
            let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string());
            rpc_ok(
                req.id,
                json!({
                    "content": [{ "type": "text", "text": text }],
                    "structuredContent": value,
                    "isError": false
                }),
                session_id,
            )
        }
        Err(err) => rpc_ok(
            req.id,
            json!({
                "content": [{ "type": "text", "text": err.to_string() }],
                "isError": true
            }),
            session_id,
        ),
    }
}

fn rpc_ok(id: Option<Value>, result: Value, session_id: Option<&str>) -> Response {
    let body = json!({
        "jsonrpc": "2.0",
        "id": id.unwrap_or(Value::Null),
        "result": result,
    });
    attach_session((StatusCode::OK, Json(body)).into_response(), session_id)
}

fn rpc_error(id: Option<Value>, code: i64, message: &str, session_id: Option<&str>) -> Response {
    let body = json!({
        "jsonrpc": "2.0",
        "id": id.unwrap_or(Value::Null),
        "error": { "code": code, "message": message },
    });
    attach_session((StatusCode::OK, Json(body)).into_response(), session_id)
}

fn attach_session(mut resp: Response, session_id: Option<&str>) -> Response {
    if let Some(sid) = session_id
        && let Ok(val) = HeaderValue::from_str(sid)
    {
        resp.headers_mut().insert(SESSION_HEADER, val);
    }
    resp
}
