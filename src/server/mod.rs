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

    let app = Router::new()
        .route("/mcp", post(mcp_handler))
        .route("/send", post(send_handler))
        .layer(CorsLayer::permissive())
        .with_state(state);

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
