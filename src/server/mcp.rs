use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime};
use tokio::sync::{Mutex, MutexGuard};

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
// list_chats waits too: a lookup filters the chat list while it searches.
static CHAT_OP: Mutex<()> = Mutex::const_new(());

/// How long to wait for the page's reply, and so the longest one step can hold the chat lock.
pub fn tool_timeout(name: &str) -> Duration {
    Duration::from_secs(match name {
        "open_chat" | "send_message" => 25,
        _ => 10,
    })
}

/// How long the page may still act, counted from dispatch. The gap to `tool_timeout` leaves it
/// time to clean up and guarantees that nothing is clicked once the chat lock is released.
const PAGE_ACTION_WINDOW: Duration = Duration::from_secs(15);

/// Script that runs one agent method. The deadline is a separate argument, so tool arguments
/// cannot set it.
pub fn agent_script(id: &str, name: &str, args: &Value, now: SystemTime) -> Result<String, String> {
    let deadline = (now + PAGE_ACTION_WINDOW)
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis();
    Ok(format!(
        "(function() {{\
        var id = {};\
        if (window.wadeskAgent) {{\
            window.wadeskAgent.call(id, {}, {}, {});\
        }} else if (window.chrome && window.chrome.webview) {{\
            window.chrome.webview.postMessage({{\
                type: 'agent_reply',\
                id: id,\
                result: {{\
                    ready: false,\
                    service: 'WA',\
                    title: document.title || 'WhatsApp',\
                    error: 'WhatsApp Web is still loading or connecting'\
                }}\
            }});\
        }}\
        }})();",
        json!(id),
        json!(name),
        json!(args.to_string()),
        deadline
    ))
}

pub async fn dispatch_tool_call(name: &str, args: Value) -> Result<Value, String> {
    let dispatcher = GLOBAL_DISPATCHER.read().map_err(|e| e.to_string())?.clone();
    let Some(dispatcher) = dispatcher else {
        return match name {
            "app_status" => Ok(json!({
                "ready": false,
                "service": "WA",
                "title": "WhatsApp Web (Headless / Connecting)"
            })),
            _ => Err("WhatsApp WebView is not connected or initialized yet".to_string()),
        };
    };
    run_tool(&dispatcher, &CHAT_OP, tool_timeout, name, args).await
}

type ChatGuard = Option<MutexGuard<'static, ()>>;

async fn run_tool(
    dispatcher: &ToolDispatcherFn,
    lock: &'static Mutex<()>,
    limit: fn(&str) -> Duration,
    name: &str,
    args: Value,
) -> Result<Value, String> {
    let mut guard: ChatGuard = None;
    if matches!(name, "open_chat" | "send_message" | "list_chats") {
        guard = Some(lock.lock().await);
    }
    let mut warning = None;
    if name == "send_message" {
        if args["text"].as_str().unwrap_or_default().trim().is_empty() {
            return Err("text required".into());
        }
        if let Some(chat) = args.get("chat") {
            let target = chat.as_str().unwrap_or_default().trim();
            if target.is_empty() {
                return Err("chat required".into());
            }
            let open = json!({"name":target});
            let (selected, held) =
                page_step(dispatcher, guard, limit("open_chat"), "open_chat", open).await?;
            guard = held;
            if selected["name"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_lowercase()
                != target.to_lowercase()
            {
                return Err("Selected chat does not match recipient".into());
            }
            warning = selected["warning"].as_str().map(str::to_owned);
        }
    }
    let result = page_step(dispatcher, guard, limit(name), name, args).await;
    match (result, warning) {
        (Ok((mut value, _)), Some(warning)) => {
            value["warning"] = warning.into();
            Ok(value)
        }
        (Err(error), Some(warning)) => Err(format!("{error}; {warning}")),
        (result, None) => result.map(|(value, _)| value),
    }
}

/// Runs one page call in its own task. If the caller goes away, the task keeps the chat lock
/// until the page replies or the limit passes, while the caller's next step never starts.
async fn page_step(
    dispatcher: &ToolDispatcherFn,
    guard: ChatGuard,
    limit: Duration,
    name: &str,
    args: Value,
) -> Result<(Value, ChatGuard), String> {
    let call = dispatcher(name.to_string(), args);
    let task = tokio::spawn(async move {
        let reply = tokio::time::timeout(limit, call).await;
        (reply, guard)
    });
    let (reply, guard) = task.await.map_err(|e| e.to_string())?;
    let value = reply.map_err(|_| "Agent RPC request timed out".to_string())??;
    if let Some(error) = value["error"].as_str() {
        return Err(match value["warning"].as_str() {
            Some(warning) => format!("{error}; {warning}"),
            None => error.to_owned(),
        });
    }
    if name == "open_chat" && value["opened"] != true {
        return Err("Chat could not be opened".into());
    }
    if name == "send_message" && value["ok"] != true {
        return Err("Message submission unconfirmed".into());
    }
    Ok((value, guard))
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
        "ping" => JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: req.id,
            result: Some(json!({})),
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

#[cfg(test)]
mod tests {
    use super::*;

    type Calls = Arc<std::sync::Mutex<Vec<String>>>;

    /// A page that records calls and never answers `silent`.
    fn page(silent: &'static str) -> (ToolDispatcherFn, Calls) {
        let calls = Calls::default();
        let trace = calls.clone();
        let dispatcher: ToolDispatcherFn = Arc::new(move |name, args| {
            trace.lock().unwrap().push(name.clone());
            Box::pin(async move {
                if name == silent {
                    std::future::pending::<()>().await;
                }
                Ok(json!({"opened": true, "ok": true, "name": args["name"]}))
            })
        });
        (dispatcher, calls)
    }

    fn short(_: &str) -> Duration {
        Duration::from_millis(100)
    }

    #[tokio::test]
    async fn silent_page_releases_the_lock_and_never_gets_the_send() {
        static LOCK: Mutex<()> = Mutex::const_new(());
        let (dispatcher, calls) = page("open_chat");
        let send = json!({"text": "hi", "chat": "Rina"});
        let result = run_tool(&dispatcher, &LOCK, short, "send_message", send).await;
        assert_eq!(result.unwrap_err(), "Agent RPC request timed out");
        assert!(LOCK.try_lock().is_ok());
        run_tool(&dispatcher, &LOCK, short, "list_chats", json!({}))
            .await
            .unwrap();
        assert_eq!(*calls.lock().unwrap(), ["open_chat", "list_chats"]);
    }

    #[tokio::test]
    async fn silent_page_releases_the_lock_after_a_disconnect() {
        static LOCK: Mutex<()> = Mutex::const_new(());
        let (dispatcher, calls) = page("open_chat");
        let send = json!({"text": "hi", "chat": "Rina"});
        let caller = run_tool(&dispatcher, &LOCK, short, "send_message", send);
        // Dropping the caller's future is what a client disconnect does.
        let gone = tokio::time::timeout(Duration::from_millis(30), caller).await;
        assert!(gone.is_err());
        assert!(LOCK.try_lock().is_err(), "the page is still working");
        let _guard = tokio::time::timeout(Duration::from_secs(5), LOCK.lock())
            .await
            .expect("the lock must be released at the limit");
        assert_eq!(*calls.lock().unwrap(), ["open_chat"]);
    }

    #[test]
    fn page_deadline_is_set_by_the_host_before_its_own_timeout() {
        for tool in ["open_chat", "send_message"] {
            assert!(PAGE_ACTION_WINDOW + Duration::from_secs(5) <= tool_timeout(tool));
        }
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let args = json!({"text": "x", "deadline": 9_999_999_999_999u64});
        let script = agent_script("req", "send_message", &args, now).unwrap();
        // The caller's value stays inside the quoted arguments.
        assert!(
            script.contains(r#"9999999999999,\"text\":\"x\"}", 1015000);"#),
            "{script}"
        );
    }
}
