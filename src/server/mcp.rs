use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock};

pub const MCP_PROTOCOL_VERSION: &str = "2025-06-18";

pub const VALID_TOOLS: &[&str] = &[
    "app_status",
    "list_chats",
    "open_chat",
    "read_messages",
    "conversation_summary",
    "send_message",
    "export_chat",
];

pub type ToolFuture = Pin<Box<dyn Future<Output = Result<Value, String>> + Send>>;
pub type ToolDispatcherFn = Arc<dyn Fn(String, Value) -> ToolFuture + Send + Sync>;

static GLOBAL_DISPATCHER: RwLock<Option<ToolDispatcherFn>> = RwLock::new(None);

pub fn set_global_tool_dispatcher(dispatcher: ToolDispatcherFn) {
    if let Ok(mut lock) = GLOBAL_DISPATCHER.write() {
        *lock = Some(dispatcher);
    }
}

// One WebView per process. Hold the same lock across selection and submission.
static CHAT_OP: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub async fn dispatch_tool_call(name: &str, args: Value) -> Result<Value, String> {
    let _guard = if matches!(name, "open_chat" | "send_message") {
        Some(CHAT_OP.lock().await)
    } else {
        None
    };
    if name == "send_message" {
        if args["text"].as_str().unwrap_or_default().trim().is_empty() {
            return Err("text required".into());
        }
        if let Some(chat) = args.get("chat") {
            let target = chat.as_str().unwrap_or_default().trim();
            if target.is_empty() {
                return Err("chat required".into());
            }
            let selected = dispatch("open_chat", json!({"name":target})).await?;
            if selected["name"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_lowercase()
                != target.to_lowercase()
            {
                return Err("Selected chat does not match recipient".into());
            }
        }
    }
    dispatch(name, args).await
}

async fn dispatch(name: &str, args: Value) -> Result<Value, String> {
    let dispatcher = {
        let lock = GLOBAL_DISPATCHER.read().map_err(|e| e.to_string())?;
        lock.clone()
    };

    if let Some(disp) = dispatcher {
        let value = disp(name.to_string(), args).await?;
        if let Some(error) = value.get("error").and_then(Value::as_str) {
            return Err(error.to_owned());
        }
        if name == "open_chat" && value["opened"] != true {
            return Err("Chat could not be opened".into());
        }
        if name == "send_message" && value["ok"] != true {
            return Err("Message submission unconfirmed".into());
        }
        Ok(value)
    } else {
        match name {
            "app_status" => Ok(json!({
                "ready": false,
                "service": "WA",
                "title": "WhatsApp Web (Headless / Connecting)"
            })),
            _ => Err("WhatsApp WebView is not connected or initialized yet".to_string()),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    pub id: Option<Value>,
    pub method: String,
    pub params: Option<Value>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i32,
    pub message: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

pub async fn handle_json_rpc(req: JsonRpcRequest) -> JsonRpcResponse {
    match req.method.as_str() {
        "initialize" => JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: req.id,
            result: Some(json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "serverInfo": {
                    "name": "wadesk",
                    "version": env!("CARGO_PKG_VERSION")
                },
                "capabilities": {
                    "tools": {}
                }
            })),
            error: None,
        },
        "tools/list" => JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: req.id,
            result: Some(json!({
                "tools": [
                    {
                        "name": "app_status",
                        "description": "Account name, service badge, and the page's ready/title status",
                        "inputSchema": { "type": "object", "properties": {} }
                    },
                    {
                        "name": "list_chats",
                        "description": "Visible chats with name, preview, unread count, and active status",
                        "inputSchema": { "type": "object", "properties": {} }
                    },
                    {
                        "name": "open_chat",
                        "description": "Opens the matching conversation by name",
                        "inputSchema": {
                            "type": "object",
                            "properties": { "name": { "type": "string" } },
                            "required": ["name"]
                        }
                    },
                    {
                        "name": "read_messages",
                        "description": "Recent messages of the active open conversation, including images, videos, audio, and documents",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "limit": { "type": "integer", "minimum":1,"maximum":500,"default": 50, "description": "Number of recent messages to return" },
                                "include_media": { "type": "boolean", "default": true, "description": "Include base64 thumbnail data URL for images and videos" },
                                "max_media_size": { "type": "integer", "minimum":1,"maximum":1600,"default": 400, "description": "Max width/height in px for thumbnail compression" }
                            }
                        }
                    },
                    {
                        "name": "conversation_summary",
                        "description": "Reply-decision data, media stats, and messages for the open conversation",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "limit": { "type": "integer", "minimum":1,"maximum":500,"default": 50, "description": "Number of recent messages to analyze" },
                                "include_media": { "type": "boolean", "default": true, "description": "Include base64 thumbnail data URL for images and videos" },
                                "max_media_size": { "type": "integer", "minimum":1,"maximum":1600,"default": 400, "description": "Max width/height in px for thumbnail compression" }
                            }
                        }
                    },
                    {
                        "name": "send_message",
                        "description": "Sends text message in the currently open conversation",
                        "inputSchema": {
                            "type": "object",
                            "properties": { "text": { "type": "string" }, "chat": { "type":"string","description":"Optional exact chat name to open and verify before sending" } },
                            "required": ["text"]
                        }
                    },
                    {
                        "name": "export_chat",
                        "description": "Exports recent messages in the active conversation",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "limit": { "type": "integer", "minimum":1,"maximum":500,"default": 50, "description": "Number of recent messages to export" },
                                "include_media": { "type": "boolean", "default": true, "description": "Include base64 thumbnail data URL for images and videos" },
                                "max_media_size": { "type": "integer", "minimum":1,"maximum":1600,"default": 400, "description": "Max width/height in px for thumbnail compression" }
                            }
                        }
                    }
                ]
            })),
            error: None,
        },
        "tools/call" => {
            let params = req.params.unwrap_or(Value::Null);
            let tool_name = params
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or_default();
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));

            if !VALID_TOOLS.contains(&tool_name) {
                return JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: req.id,
                    result: None,
                    error: Some(JsonRpcError {
                        code: -32602,
                        message: format!("Tool not found: {}", tool_name),
                    }),
                };
            }

            match dispatch_tool_call(tool_name, arguments).await {
                Ok(val) => {
                    let formatted =
                        serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string());
                    JsonRpcResponse {
                        jsonrpc: "2.0".to_string(),
                        id: req.id,
                        result: Some(json!({
                            "content": [
                                {
                                    "type": "text",
                                    "text": formatted
                                }
                            ],
                            "isError": false
                        })),
                        error: None,
                    }
                }
                Err(err_msg) => JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: req.id,
                    result: Some(json!({
                        "content": [
                            {
                                "type": "text",
                                "text": err_msg
                            }
                        ],
                        "isError": true
                    })),
                    error: None,
                },
            }
        }
        _ => JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: req.id,
            result: None,
            error: Some(JsonRpcError {
                code: -32601,
                message: format!("Method not found: {}", req.method),
            }),
        },
    }
}
