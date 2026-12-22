use wadesk::webhooks::watcher::{detect_unread_changes, ChatItem};

#[test]
fn test_detect_unread_changes() {
    let baseline = vec![
        ChatItem {
            name: "Alice".to_string(),
            unread: 0,
            preview: "old msg".to_string(),
        },
        ChatItem {
            name: "Bob".to_string(),
            unread: 1,
            preview: "need report".to_string(),
        },
    ];

    let current = vec![
        // Alice unread bertambah dari 0 ke 1 -> EVENT!
        ChatItem {
            name: "Alice".to_string(),
            unread: 1,
            preview: "pagi".to_string(),
        },
        // Bob unread tetap 1 -> NO EVENT
        ChatItem {
            name: "Bob".to_string(),
            unread: 1,
            preview: "need report".to_string(),
        },
        // Charlie chat baru dengan unread 2 -> EVENT!
        ChatItem {
            name: "Charlie".to_string(),
            unread: 2,
            preview: "meeting yuk".to_string(),
        },
    ];

    let events = detect_unread_changes(&baseline, &current, "Account 1", "default");
    assert_eq!(
        events.len(),
        2,
        "Harus menghasilkan 2 event unread bertambah"
    );

    assert_eq!(events[0].chat, "Alice");
    assert_eq!(events[0].unread, 1);
    assert_eq!(events[0].text, "pagi");
    assert_eq!(events[0].account, "Account 1");
    assert_eq!(events[0].profile, "default");
    assert_eq!(events[0].event, "message.incoming");

    assert_eq!(events[1].chat, "Charlie");
    assert_eq!(events[1].unread, 2);
}

#[test]
fn test_no_event_on_read_or_decrease() {
    let baseline = vec![ChatItem {
        name: "Alice".to_string(),
        unread: 2,
        preview: "pagi".to_string(),
    }];

    let current = vec![
        // User membaca chat, unread turun ke 0 -> NO EVENT
        ChatItem {
            name: "Alice".to_string(),
            unread: 0,
            preview: "pagi".to_string(),
        },
    ];

    let events = detect_unread_changes(&baseline, &current, "Account 1", "default");
    assert_eq!(
        events.len(),
        0,
        "Tidak boleh ada event saat unread berkurang"
    );
}

#[tokio::test]
async fn webhook_sends_its_secret_and_ignores_redirects() {
    use axum::{extract::State, http::HeaderMap, response::Redirect, routing::post, Router};
    use std::sync::{Arc, Mutex};
    use wadesk::webhooks::watcher::{send_webhook_event, webhook_client, WebhookPayload};

    type Hits = Arc<Mutex<Vec<(&'static str, String)>>>;
    fn record(hits: &Hits, route: &'static str, headers: &HeaderMap) {
        let secret = headers["x-wadesk-secret"].to_str().unwrap().to_owned();
        hits.lock().unwrap().push((route, secret));
    }
    let hits = Hits::default();
    let app = Router::new()
        .route(
            "/hook",
            post(|State(hits): State<Hits>, headers: HeaderMap| async move {
                record(&hits, "hook", &headers);
                Redirect::temporary("/elsewhere")
            }),
        )
        .route(
            "/elsewhere",
            post(|State(hits): State<Hits>, headers: HeaderMap| async move {
                record(&hits, "elsewhere", &headers);
            }),
        )
        .with_state(hits.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/hook", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });

    let payload = WebhookPayload {
        event: "message.incoming".into(),
        account: "Account 1".into(),
        profile: "default".into(),
        service: "WA".into(),
        chat: "Alice".into(),
        phone: String::new(),
        text: "hi".into(),
        unread: 1,
        time: "now".into(),
    };
    let client = webhook_client().unwrap();
    send_webhook_event(&client, &url, "hook-secret", "default", &payload).await;
    assert_eq!(*hits.lock().unwrap(), [("hook", "hook-secret".to_string())]);
}
