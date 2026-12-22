use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wadesk::server::mcp::{dispatch_tool_call, set_global_tool_dispatcher, tool_timeout};

// The dispatcher is global, so these tests take turns.
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A lookup filters the chat list, so the webhook poll must not read it meanwhile.
#[tokio::test]
async fn list_chats_waits_for_a_running_lookup() {
    let _turn = TURN.lock().await;
    let events = Arc::new(Mutex::new(Vec::new()));
    let trace = events.clone();
    set_global_tool_dispatcher(Arc::new(move |name, args| {
        let trace = trace.clone();
        Box::pin(async move {
            trace.lock().unwrap().push(format!("{name} start"));
            tokio::time::sleep(Duration::from_millis(50)).await;
            trace.lock().unwrap().push(format!("{name} end"));
            Ok(json!({"opened": true, "name": args["name"]}))
        })
    }));
    let (opened, listed) = tokio::join!(
        dispatch_tool_call("open_chat", json!({"name": "Rina"})),
        dispatch_tool_call("list_chats", json!({})),
    );
    opened.unwrap();
    listed.unwrap();
    assert_eq!(
        *events.lock().unwrap(),
        [
            "open_chat start",
            "open_chat end",
            "list_chats start",
            "list_chats end"
        ]
    );
}

/// Dropping the caller's future is what a client disconnect does.
#[tokio::test]
async fn disconnect_during_a_lookup_sends_nothing_and_keeps_the_lock() {
    let _turn = TURN.lock().await;
    let events = Arc::new(Mutex::new(Vec::new()));
    let trace = events.clone();
    set_global_tool_dispatcher(Arc::new(move |name, args| {
        let trace = trace.clone();
        Box::pin(async move {
            trace.lock().unwrap().push(format!("{name} start"));
            tokio::time::sleep(Duration::from_millis(200)).await;
            trace.lock().unwrap().push(format!("{name} end"));
            Ok(json!({"opened": true, "ok": true, "name": args["name"]}))
        })
    }));
    let send = dispatch_tool_call("send_message", json!({"text": "hi", "chat": "Rina"}));
    let gone = tokio::time::timeout(Duration::from_millis(50), send).await;
    assert!(gone.is_err());
    dispatch_tool_call("list_chats", json!({})).await.unwrap();
    assert_eq!(
        *events.lock().unwrap(),
        [
            "open_chat start",
            "open_chat end",
            "list_chats start",
            "list_chats end"
        ]
    );
}

#[tokio::test]
async fn uncleared_search_is_reported_to_the_caller() {
    let _turn = TURN.lock().await;
    set_global_tool_dispatcher(Arc::new(|name, args| {
        Box::pin(async move {
            Ok(match (name.as_str(), args["name"].as_str()) {
                ("open_chat", Some("Rina")) => {
                    json!({"opened": true, "name": "Rina", "warning": "not cleared"})
                }
                ("open_chat", _) => {
                    json!({"opened": false, "error": "not found", "warning": "not cleared"})
                }
                _ => json!({"ok": args["text"] != "bad"}),
            })
        })
    }));
    let send = |chat, text| dispatch_tool_call("send_message", json!({"text": text, "chat": chat}));
    assert_eq!(
        send("Doni", "hi").await.unwrap_err(),
        "not found; not cleared"
    );
    assert_eq!(send("Rina", "hi").await.unwrap()["warning"], "not cleared");
    assert!(send("Rina", "bad")
        .await
        .unwrap_err()
        .ends_with("; not cleared"));
}

#[test]
fn lookups_outlast_the_page_side_deadline() {
    for tool in ["open_chat", "send_message"] {
        assert!(tool_timeout(tool) >= Duration::from_secs(20));
    }
    assert_eq!(tool_timeout("list_chats"), Duration::from_secs(10));
}
