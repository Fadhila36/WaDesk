pub mod discovery;
pub mod mcp;
pub mod send_api;

use crate::config::{AppPaths, DEFAULT_MCP_PORT};
use crate::error::Result;
use crate::security::token::TokenManager;
use crate::server::discovery::write_mcp_discovery;
use crate::server::mcp::{handle_json_rpc, JsonRpcRequest};
use crate::server::send_api::SendPacer;
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use std::net::SocketAddr;
use std::sync::Arc;
use tower_http::cors::CorsLayer;

#[derive(Clone)]
pub struct ServerState {
    pub token: String,
    pub pacer: Arc<SendPacer>,
}

pub struct ServerHandle {
    pub addr: SocketAddr,
    pub port: u16,
}

pub async fn start_loopback_server(
    token: String,
    webhook_secret: &str,
    paths: &AppPaths,
) -> Result<ServerHandle> {
    let state = ServerState {
        token: token.clone(),
        pacer: Arc::new(SendPacer::default()),
    };

    let app = router(state);

    // Coba bind port default 5987 terlebih dahulu
    let listener =
        match tokio::net::TcpListener::bind(format!("127.0.0.1:{}", DEFAULT_MCP_PORT)).await {
            Ok(l) => l,
            Err(_) => {
                // Fallback ke ephemeral port
                tokio::net::TcpListener::bind("127.0.0.1:0").await?
            }
        };

    let addr = listener.local_addr()?;
    let url = format!("http://{}/mcp", addr);

    // Tulis endpoint discovery
    write_mcp_discovery(&paths.discovery_file, &url, &token, webhook_secret)?;

    tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, app).await {
            eprintln!("Loopback server stopped: {err}");
        }
    });

    Ok(ServerHandle {
        addr,
        port: addr.port(),
    })
}

fn router(state: ServerState) -> Router {
    Router::new()
        .route("/mcp", post(mcp_handler))
        .route("/send", post(send_handler))
        .layer(CorsLayer::permissive())
        .with_state(state)
}

async fn mcp_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(req): Json<JsonRpcRequest>,
) -> Response {
    // Constant-time token verification
    let auth_header = headers
        .get("authorization")
        .and_then(|h| h.to_str().ok())
        .unwrap_or_default();

    if !TokenManager::verify_bearer(&state.token, auth_header) {
        return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
    }

    if req.id.is_none() {
        // MCP 2025-06-18: a notification gets 202 with no body and never a JSON-RPC response.
        if req.method.starts_with("notifications/") {
            return StatusCode::ACCEPTED.into_response();
        }
        // Anything else is a request, which must have an ID. Do not run it.
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "jsonrpc": "2.0",
                "error": { "code": -32600, "message": "Request id is required" }
            })),
        )
            .into_response();
    }

    let resp = handle_json_rpc(req).await;
    (StatusCode::OK, Json(resp)).into_response()
}

async fn send_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(payload): Json<send_api::SendMessageRequest>,
) -> Response {
    let auth_header = headers
        .get("authorization")
        .and_then(|h| h.to_str().ok())
        .unwrap_or_default();

    if !TokenManager::verify_bearer(&state.token, auth_header) {
        return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
    }

    if payload.text.trim().is_empty() || payload.chat.as_ref().is_some_and(|c| c.trim().is_empty())
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"ok":false,"error":"Empty text or recipient"})),
        )
            .into_response();
    }
    if let Some(pace) = payload.pace_ms {
        state.pacer.pace(pace).await;
    }
    let mut args = serde_json::json!({"text":payload.text});
    if let Some(name) = payload.chat {
        args["chat"] = name.into();
    }
    match mcp::dispatch_tool_call("send_message", args).await {
        Ok(res) => (
            StatusCode::OK,
            Json(serde_json::json!({ "ok": true, "result": res })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": e })),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Mutex;

    async fn serve() -> String {
        let state = ServerState {
            token: "demo".into(),
            pacer: Default::default(),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router(state)).await });
        url
    }

    async fn post_mcp(url: &str, token: &str, body: serde_json::Value) -> (u16, String) {
        let response = reqwest::Client::new()
            .post(url)
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .unwrap();
        (response.status().as_u16(), response.text().await.unwrap())
    }

    #[tokio::test]
    async fn notifications_get_an_empty_202() {
        let url = serve().await;
        for method in ["notifications/initialized", "notifications/cancelled"] {
            let body = json!({"jsonrpc": "2.0", "method": method});
            let reply = post_mcp(&url, "demo", body.clone()).await;
            assert_eq!(reply, (202, String::new()), "{method}");
            assert_eq!(post_mcp(&url, "wrong", body).await.0, 401);
        }
    }

    #[tokio::test]
    async fn requests_without_an_id_are_rejected() {
        let url = serve().await;
        let body = json!({"jsonrpc": "2.0", "method": "tools/list"});
        let (status, text) = post_mcp(&url, "demo", body).await;
        let reply: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(status, 400);
        assert_eq!(reply["error"]["code"], -32600);
        assert!(reply.get("id").is_none());
    }

    #[tokio::test]
    async fn ping_returns_an_empty_result() {
        let url = serve().await;
        let body = json!({"jsonrpc": "2.0", "id": "123", "method": "ping"});
        let (status, text) = post_mcp(&url, "demo", body).await;
        let reply: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(status, 200);
        assert_eq!(reply, json!({"jsonrpc": "2.0", "id": "123", "result": {}}));
    }

    #[tokio::test]
    async fn send_requires_confirmed_target_and_propagates_failure() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let trace = calls.clone();
        mcp::set_global_tool_dispatcher(Arc::new(move |name, args| {
            trace.lock().unwrap().push(name.clone());
            Box::pin(async move {
                Ok(match name.as_str() {
                    "open_chat" if args["name"] == "Rina" => json!({"opened":true,"name":"Rina"}),
                    "open_chat" => json!({"opened":false,"searched":true}),
                    _ => json!({"ok":false,"error":"composer not found"}),
                })
            })
        }));
        for chat in ["missing", "Rina"] {
            let state = ServerState {
                token: "demo".into(),
                pacer: Default::default(),
            };
            let mut headers = HeaderMap::new();
            headers.insert("authorization", "Bearer demo".parse().unwrap());
            let res = send_handler(
                State(state),
                headers,
                Json(send_api::SendMessageRequest {
                    text: "hello".into(),
                    chat: Some(chat.into()),
                    pace_ms: None,
                }),
            )
            .await;
            assert!(!res.status().is_success());
            let body = axum::body::to_bytes(res.into_body(), 4096).await.unwrap();
            let data: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(data["ok"], false);
        }
        assert_eq!(
            *calls.lock().unwrap(),
            ["open_chat", "open_chat", "send_message"]
        );
    }
}
