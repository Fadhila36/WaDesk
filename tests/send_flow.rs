use serde_json::json;
use std::sync::Arc;
use wadesk::server::mcp::{handle_json_rpc, set_global_tool_dispatcher};

#[tokio::test]
async fn failed_composer_is_a_tool_error() {
    set_global_tool_dispatcher(Arc::new(|_, _| {
        Box::pin(async { Ok(json!({"ok":false,"error":"composer not found"})) })
    }));
    let request = serde_json::from_value(json!({
        "jsonrpc":"2.0","method":"tools/call","id":1,
        "params":{"name":"send_message","arguments":{"text":"Hello"}}
    }))
    .unwrap();
    let result = handle_json_rpc(request).await.result.unwrap();
    assert_eq!(result["isError"], true);
}
