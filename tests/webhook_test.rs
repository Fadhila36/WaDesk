use axum::{extract::State, http::StatusCode, routing::post, Json, Router};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wadesk::webhooks::watcher::{
    rfc3339_utc, webhook_client, ChatItem, ConfigReader, UnreadTracker, WebhookPayload,
    WebhookSender, QUEUE_LIMIT, RETRY_DELAYS,
};

type Row = (&'static str, u32, &'static str);

fn chats(rows: &[Row]) -> Vec<ChatItem> {
    rows.iter()
        .map(|(name, unread, preview)| ChatItem {
            name: name.to_string(),
            unread: *unread,
            preview: preview.to_string(),
        })
        .collect()
}

/// Polls the tracker once and returns the events as (chat, unread, text).
fn poll(tracker: &mut UnreadTracker, rows: &[Row]) -> Vec<(String, u32, String)> {
    tracker
        .observe(&chats(rows))
        .into_iter()
        .map(|c| (c.name.clone(), c.unread, c.preview.clone()))
        .collect()
}

fn event(row: Row) -> (String, u32, String) {
    (row.0.into(), row.1, row.2.into())
}

/// A tracker whose baseline is `rows`: the list has loaded once two polls agree.
fn loaded(rows: &[Row]) -> UnreadTracker {
    let mut tracker = UnreadTracker::default();
    assert!(poll(&mut tracker, rows).is_empty());
    assert!(poll(&mut tracker, rows).is_empty());
    tracker
}

#[test]
fn new_messages_fire_once() {
    let mut tracker = loaded(&[("Alice", 0, "old msg"), ("Bob", 1, "need report")]);
    let now = [
        ("Alice", 1, "pagi"),
        ("Bob", 1, "need report"),
        ("Charlie", 2, "meeting yuk"),
    ];
    assert_eq!(poll(&mut tracker, &now), [event(now[0]), event(now[2])]);
    assert!(poll(&mut tracker, &now).is_empty());
}

#[test]
fn reading_is_silent_and_the_same_text_can_fire_again() {
    let mut tracker = loaded(&[("Alice", 0, "hai")]);
    let ok = ("Alice", 1, "ok");
    assert_eq!(poll(&mut tracker, &[ok]), [event(ok)]);
    assert!(poll(&mut tracker, &[("Alice", 0, "ok")]).is_empty());
    assert_eq!(poll(&mut tracker, &[ok]), [event(ok)]);
}

#[test]
fn empty_first_poll_is_not_a_baseline() {
    let mut tracker = UnreadTracker::default();
    let rows = [("Alice", 3, "pagi"), ("Bob", 1, "halo")];
    assert!(poll(&mut tracker, &[]).is_empty());
    assert!(poll(&mut tracker, &rows).is_empty());
    assert!(poll(&mut tracker, &rows).is_empty());
    // A reload empties the list again.
    assert!(poll(&mut tracker, &[]).is_empty());
    assert!(poll(&mut tracker, &rows).is_empty());
    let new = ("Alice", 4, "siang");
    assert_eq!(poll(&mut tracker, &[new, rows[1]]), [event(new)]);
}

#[test]
fn partly_loaded_list_is_not_a_baseline() {
    let mut tracker = UnreadTracker::default();
    let rows = [("Alice", 3, "pagi"), ("Bob", 1, "halo")];
    assert!(poll(&mut tracker, &rows[..1]).is_empty());
    assert!(poll(&mut tracker, &rows).is_empty());
    assert!(poll(&mut tracker, &rows).is_empty());
}

#[test]
fn chat_that_disappears_and_returns_is_silent() {
    let rows = [("Alice", 2, "pagi"), ("Bob", 0, "halo")];
    let mut tracker = loaded(&rows);
    for _ in 0..3 {
        assert!(poll(&mut tracker, &rows[1..]).is_empty());
        assert!(poll(&mut tracker, &rows).is_empty());
    }
    // A message that arrived while the chat was out of view still counts.
    assert!(poll(&mut tracker, &rows[1..]).is_empty());
    let new = ("Alice", 3, "siang");
    assert_eq!(poll(&mut tracker, &[new, rows[1]]), [event(new)]);
}

/// A poll during a search that shows `results`. The agent reports the search instead of them.
fn search_poll(tracker: &mut UnreadTracker, _results: &[Row]) {
    tracker.skip_search(true);
}

#[test]
fn search_seen_only_afterwards_skips_one_poll() {
    let rows = [("Alice", 1, "ok")];
    let mut tracker = loaded(&rows);
    tracker.skip_search(false);
    let new = ("Alice", 2, "baru");
    assert_eq!(poll(&mut tracker, &[new]), [event(new)]);
    // The box was cleared before this second report, so its results are gone too.
    tracker.skip_search(true);
    tracker.skip_search(false);
    let new = ("Alice", 3, "lagi");
    assert_eq!(poll(&mut tracker, &[new]), [event(new)]);
}

#[test]
fn search_result_without_a_badge_does_not_refire_the_chat() {
    let rows = [("Alice", 2, "pagi")];
    let result = [("Alice", 0, "laporan lama")];
    let mut tracker = loaded(&rows);
    for _ in 0..3 {
        search_poll(&mut tracker, &result);
        // The results can still be on screen just after the box is cleared.
        assert!(poll(&mut tracker, &result).is_empty());
        assert!(poll(&mut tracker, &rows).is_empty());
    }
}

#[test]
fn search_that_repeats_a_chat_does_not_weaken_detection() {
    let read = ("Alice", 0, "hai");
    let mut tracker = loaded(&[read]);
    search_poll(&mut tracker, &[read, ("Alice", 0, "a"), ("Alice", 0, "b")]);
    assert!(poll(&mut tracker, &[read]).is_empty());
    let ok = ("Alice", 1, "ok");
    for _ in 0..3 {
        assert_eq!(poll(&mut tracker, &[ok]), [event(ok)]);
        assert!(poll(&mut tracker, &[("Alice", 0, "ok")]).is_empty());
    }
}

#[test]
fn messages_during_a_long_search_are_reported_afterwards() {
    let bob = ("Bob", 2, "halo");
    let mut tracker = loaded(&[("Alice", 1, "pagi"), bob]);
    for _ in 0..1000 {
        search_poll(&mut tracker, &[("Zaki", 0, "lama")]);
    }
    let now = [("Alice", 1, "siang"), bob, ("Citra", 1, "baru")];
    assert!(poll(&mut tracker, &now).is_empty());
    assert_eq!(poll(&mut tracker, &now), [event(now[0]), event(now[2])]);
    assert!(poll(&mut tracker, &now).is_empty());
}

#[test]
fn same_text_after_our_reply_is_reported() {
    let mut tracker = loaded(&[("Alice", 0, "hai")]);
    let menu = ("Alice", 1, "menu");
    for _ in 0..3 {
        assert_eq!(poll(&mut tracker, &[menu]), [event(menu)]);
        assert!(poll(&mut tracker, &[menu]).is_empty());
        assert!(poll(&mut tracker, &[("Alice", 0, "balasan kami")]).is_empty());
    }
}

#[test]
fn chat_read_elsewhere_while_out_of_view_is_reported() {
    let bob = ("Bob", 0, "halo");
    for new in [("Alice", 1, "penting"), ("Alice", 5, "penting")] {
        let mut tracker = loaded(&[("Alice", 5, "e"), bob]);
        assert!(poll(&mut tracker, &[bob]).is_empty());
        assert_eq!(poll(&mut tracker, &[new, bob]), [event(new)]);
        assert!(poll(&mut tracker, &[new, bob]).is_empty());
        assert!(poll(&mut tracker, &[bob]).is_empty());
        assert!(poll(&mut tracker, &[new, bob]).is_empty());
    }
}

#[test]
fn changes_without_a_new_message_are_silent() {
    let pagi = ("Alice", 3, "pagi");
    let mut tracker = loaded(&[pagi]);
    // Typing in view, then partly read on the phone.
    assert!(poll(&mut tracker, &[("Alice", 3, "typing…")]).is_empty());
    assert!(poll(&mut tracker, &[pagi]).is_empty());
    assert!(poll(&mut tracker, &[("Alice", 1, "pagi")]).is_empty());
    // A reload shows rows before their text and badge.
    let mut tracker = loaded(&[pagi]);
    for loading in [("Alice", 0, ""), ("Alice", 3, "")] {
        assert!(poll(&mut tracker, &[]).is_empty());
        assert!(poll(&mut tracker, &[loading]).is_empty());
        assert!(poll(&mut tracker, &[pagi]).is_empty());
    }
}

#[test]
fn namesakes_do_not_repeat() {
    let (a, b) = (("Budi", 1, "pagi"), ("Budi", 0, "ok"));
    for order in [[a, b], [b, a]] {
        let mut tracker = loaded(&order);
        for _ in 0..3 {
            assert!(poll(&mut tracker, &order).is_empty());
            assert!(poll(&mut tracker, &[b, a]).is_empty());
            // Scrolling can leave either one in view.
            assert!(poll(&mut tracker, &[a]).is_empty());
            assert!(poll(&mut tracker, &[b]).is_empty());
        }
    }
    // Previews may be missing altogether.
    let blank = [("Budi", 1, ""), ("Budi", 0, "")];
    let mut tracker = loaded(&blank);
    for _ in 0..3 {
        assert!(poll(&mut tracker, &blank[..1]).is_empty());
        assert!(poll(&mut tracker, &blank[1..]).is_empty());
        assert!(poll(&mut tracker, &blank).is_empty());
    }
}

#[test]
fn namesake_still_reports_new_messages() {
    let (a, b) = (("Budi", 1, "pagi"), ("Budi", 0, "ok"));
    let mut tracker = loaded(&[a, b]);
    let new = ("Budi", 1, "siang");
    assert_eq!(poll(&mut tracker, &[a, new]), [event(new)]);
    assert!(poll(&mut tracker, &[new, a]).is_empty());

    // With the other one out of view.
    let mut tracker = loaded(&[("Budi", 0, "lama"), b]);
    for text in ["satu", "dua"] {
        assert_eq!(
            poll(&mut tracker, &[("Budi", 1, text)]),
            [event(("Budi", 1, text))]
        );
        assert!(poll(&mut tracker, &[("Budi", 0, text)]).is_empty());
    }
}

#[test]
fn time_is_rfc3339_utc() {
    for (secs, text) in [
        (0, "1970-01-01T00:00:00Z"),
        (951_827_696, "2000-02-29T12:34:56Z"),
        (1_798_761_599, "2026-12-31T23:59:59Z"),
        (4_107_542_400, "2100-03-01T00:00:00Z"),
    ] {
        let time = std::time::UNIX_EPOCH + Duration::from_secs(secs);
        assert_eq!(rfc3339_utc(time), text);
    }
}

fn payload(chat: &str) -> WebhookPayload {
    WebhookPayload {
        event: "message.incoming".into(),
        account: "Account 1".into(),
        profile: "default".into(),
        service: "WA".into(),
        chat: chat.into(),
        phone: String::new(),
        text: "hi".into(),
        unread: 1,
        time: "2026-12-26T05:17:58Z".into(),
    }
}

/// Answers with `replies` in order, then 200, and records every body.
#[derive(Clone, Default)]
struct Receiver {
    replies: Arc<Mutex<Vec<u16>>>,
    bodies: Arc<Mutex<Vec<Value>>>,
}

impl Receiver {
    async fn start(replies: &[u16]) -> (Self, String) {
        let receiver = Self::default();
        *receiver.replies.lock().unwrap() = replies.iter().rev().copied().collect();
        let app = Router::new()
            .route(
                "/hook",
                post(
                    |State(receiver): State<Receiver>, Json(body): Json<Value>| async move {
                        receiver.bodies.lock().unwrap().push(body);
                        let reply = receiver.replies.lock().unwrap().pop();
                        StatusCode::from_u16(reply.unwrap_or(200)).unwrap()
                    },
                ),
            )
            .with_state(receiver.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/hook", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        (receiver, url)
    }

    fn chats(&self) -> Vec<String> {
        let bodies = self.bodies.lock().unwrap();
        let name = |body: &Value| body["chat"].as_str().unwrap().to_owned();
        bodies.iter().map(name).collect()
    }

    async fn wait_for(&self, count: usize) {
        tokio::time::timeout(Duration::from_secs(20), async {
            while self.bodies.lock().unwrap().len() < count {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("expected {count} requests, got {:?}", self.chats()));
    }
}

const FAST: &[Duration] = &[Duration::from_millis(20); 4];

fn sender(delays: &'static [Duration], urls: &[&String]) -> WebhookSender {
    let mut sender = WebhookSender::new(webhook_client().unwrap(), "hook-secret".into(), delays);
    sender.set_urls(&urls.iter().map(|url| url.to_string()).collect::<Vec<_>>());
    sender
}

#[tokio::test]
async fn failed_delivery_is_retried_until_the_receiver_recovers() {
    let (receiver, url) = Receiver::start(&[503, 500, 429]).await;
    let sender = sender(FAST, &[&url]);
    sender.send(payload("Alice"));
    sender.send(payload("Bob"));
    receiver.wait_for(5).await;
    assert_eq!(
        receiver.chats(),
        ["Alice", "Alice", "Alice", "Alice", "Bob"]
    );
    // A receiver can recognise a repeat: every attempt has the same body.
    let bodies = receiver.bodies.lock().unwrap();
    assert!(bodies[..4]
        .iter()
        .all(|body| *body == json!(payload("Alice"))));
}

#[tokio::test]
async fn connection_failure_is_retried() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/hook", listener.local_addr().unwrap());
    let hits = Arc::new(Mutex::new(0));
    let count = hits.clone();
    tokio::spawn(async move {
        // Hang up on the first connection, then answer normally.
        drop(listener.accept().await.unwrap());
        let app = Router::new().route(
            "/hook",
            post(move || async move {
                *count.lock().unwrap() += 1;
            }),
        );
        axum::serve(listener, app).await
    });
    let sender = sender(FAST, &[&url]);
    sender.send(payload("Alice"));
    tokio::time::timeout(Duration::from_secs(20), async {
        while *hits.lock().unwrap() == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the event must arrive after the first connection fails");
}

#[tokio::test]
async fn retries_stop_at_the_limit() {
    let (receiver, url) = Receiver::start(&[500; 5]).await;
    let sender = sender(FAST, &[&url]);
    sender.send(payload("Alice"));
    sender.send(payload("Bob"));
    receiver.wait_for(6).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        receiver.chats(),
        ["Alice", "Alice", "Alice", "Alice", "Alice", "Bob"]
    );
    assert_eq!(RETRY_DELAYS.len(), FAST.len());
}

#[tokio::test]
async fn rejected_events_are_not_retried() {
    let (receiver, url) = Receiver::start(&[400, 401, 404]).await;
    let sender = sender(FAST, &[&url]);
    for chat in ["A", "B", "C", "D"] {
        sender.send(payload(chat));
    }
    receiver.wait_for(4).await;
    assert_eq!(receiver.chats(), ["A", "B", "C", "D"]);
}

#[tokio::test]
async fn failing_receiver_does_not_delay_the_others() {
    const NEVER: &[Duration] = &[Duration::from_secs(600)];
    let (down, down_url) = Receiver::start(&[500]).await;
    let (up, up_url) = Receiver::start(&[]).await;
    let sender = sender(NEVER, &[&down_url, &up_url]);
    for chat in ["A", "B", "C"] {
        sender.send(payload(chat));
    }
    up.wait_for(3).await;
    down.wait_for(1).await;
    assert_eq!(up.chats(), ["A", "B", "C"]);
    assert_eq!(down.chats(), ["A"]);
}

#[tokio::test]
async fn queue_is_bounded() {
    let (receiver, url) = Receiver::start(&[]).await;
    let sender = sender(FAST, &[&url]);
    // Nothing is delivered before the first await, so all of these have to queue.
    for i in 0..QUEUE_LIMIT + 10 {
        sender.send(payload(&i.to_string()));
    }
    receiver.wait_for(QUEUE_LIMIT).await;
    sender.send(payload("later"));
    receiver.wait_for(QUEUE_LIMIT + 1).await;
    let chats = receiver.chats();
    assert_eq!(chats[QUEUE_LIMIT - 1], (QUEUE_LIMIT - 1).to_string());
    assert_eq!(chats[QUEUE_LIMIT..], ["later"]);
}

#[tokio::test]
async fn removed_url_gets_no_queued_events() {
    const DELAY: &[Duration] = &[Duration::from_millis(500)];
    let (receiver, url) = Receiver::start(&[500]).await;
    let mut sender = sender(DELAY, &[&url]);
    sender.send(payload("A"));
    sender.send(payload("B"));
    receiver.wait_for(1).await;
    sender.set_urls(&[]);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(receiver.chats(), ["A"]);
}

#[tokio::test]
async fn briefly_missing_config_keeps_queued_events() {
    const DELAY: &[Duration] = &[Duration::from_millis(300)];
    let (receiver, url) = Receiver::start(&[500]).await;
    let file = std::env::temp_dir().join(format!("wadesk_config_{}.json", std::process::id()));
    let config = json!({ "urls": [url] }).to_string();
    std::fs::write(&file, &config).unwrap();
    let mut reader = ConfigReader::default();
    let mut sender = sender(DELAY, &[]);
    let mut reload = |sender: &mut WebhookSender| {
        let config = reader.read(&file);
        if let Some(config) = &config {
            sender.set_urls(&config.urls);
        }
        config.map(|config| config.urls.len())
    };
    assert_eq!(reload(&mut sender), Some(1));
    sender.send(payload("A"));
    sender.send(payload("B"));
    receiver.wait_for(1).await;
    // Twice, with a good read between: single misses never add up.
    for _ in 0..2 {
        std::fs::remove_file(&file).unwrap();
        reload(&mut sender);
        std::fs::write(&file, &config).unwrap();
        assert_eq!(reload(&mut sender), Some(1));
    }
    receiver.wait_for(3).await;
    assert_eq!(receiver.chats(), ["A", "A", "B"]);

    std::fs::remove_file(&file).unwrap();
    reload(&mut sender);
    assert_eq!(
        reload(&mut sender),
        Some(0),
        "a deleted file stops delivery"
    );
}

// The dispatcher is global, so the tests that run the watcher take turns.
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Runs the watcher against `reply`, which gets the poll number and whether the caller asked to
/// be told about a search. Returns the first event.
async fn first_event(
    name: &str,
    reply: impl Fn(usize, bool) -> Result<Value, String> + Send + Sync + 'static,
) -> Value {
    use wadesk::server::mcp::set_global_tool_dispatcher;
    use wadesk::webhooks::watcher::run_webhook_watcher_task;

    let polls = Mutex::new(0);
    set_global_tool_dispatcher(Arc::new(move |_, args| {
        let mut poll = polls.lock().unwrap();
        *poll += 1;
        let reply = reply(*poll, args["report_search"] == true);
        Box::pin(async move { reply })
    }));
    let (receiver, url) = Receiver::start(&[]).await;
    let file = std::env::temp_dir().join(format!("wadesk_{name}_{}.json", std::process::id()));
    std::fs::write(&file, json!({ "urls": [url] }).to_string()).unwrap();
    let task = tokio::spawn(run_webhook_watcher_task(
        file.clone(),
        "hook-secret".into(),
        "default".into(),
        "Account 1".into(),
    ));
    let limit = tokio::time::timeout(Duration::from_secs(40), async {
        while receiver.bodies.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    task.abort();
    let _ = std::fs::remove_file(&file);
    limit.expect("the watcher must report the message");
    let body = receiver.bodies.lock().unwrap()[0].clone();
    body
}

#[tokio::test]
async fn watcher_ignores_the_list_during_a_search() {
    let _turn = TURN.lock().await;
    let body = first_event("search", |poll, tells_search| {
        let alice =
            |unread, preview| json!({"name": "Alice", "unread": unread, "preview": preview});
        Ok(match poll {
            1 | 2 => json!([alice(1, "ok")]),
            3 if tells_search => json!({"searching": true, "box_has_text": true}),
            // Search results: the chat itself and two of its messages.
            3 => json!([alice(1, "ok"), alice(0, "x"), alice(0, "y")]),
            4 => json!([alice(1, "ok")]),
            5 => json!([alice(0, "ok")]),
            _ => json!([alice(1, "ok")]),
        })
    })
    .await;
    assert_eq!(
        (&body["chat"], &body["text"]),
        (&json!("Alice"), &json!("ok"))
    );
}

#[tokio::test]
async fn watcher_ignores_the_first_list_after_a_search() {
    let _turn = TURN.lock().await;
    let body = first_event("after_search", |poll, _| {
        let alice =
            |unread, preview| json!([{"name": "Alice", "unread": unread, "preview": preview}]);
        Ok(match poll {
            1 | 2 => alice(1, "ok"),
            3 => json!({"searching": true, "box_has_text": true}),
            // A result that is still on screen.
            4 => alice(2, "hasil pencarian"),
            _ => alice(2, "baru"),
        })
    })
    .await;
    assert_eq!(body["text"], "baru");
}

#[tokio::test]
async fn watcher_counts_a_failed_poll_as_an_absence() {
    let _turn = TURN.lock().await;
    let body = first_event("failed", |poll, _| {
        let alice = |preview| Ok(json!([{"name": "Alice", "unread": 1, "preview": preview}]));
        match poll {
            1 | 2 => alice("satu"),
            // In view the same count with new text is silent, as for "typing…".
            3 => alice("dua"),
            4 => Err("timeout".into()),
            // During the failure the chat may have been read and got a message.
            _ => alice("tiga"),
        }
    })
    .await;
    assert_eq!(body["text"], "tiga");
}

/// Not a real test on its own: the test below reads what it logs.
#[tokio::test]
async fn pause_process() {
    if std::env::var_os("WADESK_TEST_PAUSE").is_none() {
        return;
    }
    first_event("pause", |poll, _| {
        let alice = |unread| json!([{"name": "Alice", "unread": unread, "preview": "ok"}]);
        Ok(match poll {
            1 | 2 => alice(1),
            // Left by our own search, which is no reason to log.
            3 => json!({"searching": true, "box_has_text": false}),
            4 | 5 => json!({"searching": true, "box_has_text": true}),
            6 => alice(1),
            _ => alice(2),
        })
    })
    .await;
}

#[test]
fn a_pause_is_logged_once() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["pause_process", "--exact", "--nocapture"])
        .env("WADESK_TEST_PAUSE", "1")
        .output()
        .unwrap();
    assert!(output.status.success());
    let log = String::from_utf8_lossy(&output.stderr);
    assert_eq!(log.matches("Webhooks paused").count(), 1, "{log}");
}

#[tokio::test]
async fn polls_are_spaced_after_a_slow_page() {
    use wadesk::server::mcp::set_global_tool_dispatcher;
    use wadesk::webhooks::watcher::run_webhook_watcher_task;

    let _turn = TURN.lock().await;
    let (starts, mut started) = tokio::sync::mpsc::unbounded_channel();
    set_global_tool_dispatcher(Arc::new(move |_, _| {
        starts.send(std::time::Instant::now()).unwrap();
        Box::pin(async {
            tokio::time::sleep(Duration::from_millis(4500)).await;
            Ok(json!([]))
        })
    }));
    let file = std::env::temp_dir().join(format!("wadesk_slow_{}.json", std::process::id()));
    std::fs::write(&file, r#"{"urls":["http://127.0.0.1:9/x"]}"#).unwrap();
    let args = ["s", "p", "a"].map(String::from);
    let [secret, profile, account] = args;
    let task = tokio::spawn(run_webhook_watcher_task(
        file.clone(),
        secret,
        profile,
        account,
    ));
    let first = started.recv().await.unwrap();
    let second = started.recv().await.unwrap();
    task.abort();
    let _ = std::fs::remove_file(&file);
    // 4.5 s for the reply, then 4 s until the next poll.
    let gap = second - first;
    assert!(
        gap >= Duration::from_millis(8400),
        "next poll after {gap:?}"
    );
}

#[tokio::test]
async fn watcher_posts_new_messages_with_a_real_time() {
    let _turn = TURN.lock().await;
    use wadesk::server::mcp::set_global_tool_dispatcher;
    use wadesk::webhooks::watcher::run_webhook_watcher_task;

    // One reply per poll: loading, two for the baseline, then a new message.
    let polls = Arc::new(Mutex::new(0));
    let count = polls.clone();
    set_global_tool_dispatcher(Arc::new(move |_, _| {
        let mut poll = count.lock().unwrap();
        *poll += 1;
        let reply = match *poll {
            1 => json!([]),
            2 | 3 => json!([{"name": "Alice", "unread": 2, "preview": "old"}]),
            _ => json!([{"name": "Alice", "unread": 3, "preview": "new"}]),
        };
        Box::pin(async move { Ok(reply) })
    }));
    let (receiver, url) = Receiver::start(&[]).await;
    let dir = std::env::temp_dir().join(format!("wadesk_hook_test_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("webhooks.json");
    std::fs::write(&file, json!({ "urls": [url] }).to_string()).unwrap();
    let start = rfc3339_utc(std::time::SystemTime::now());
    let task = tokio::spawn(run_webhook_watcher_task(
        file,
        "hook-secret".into(),
        "default".into(),
        "Account 1".into(),
    ));
    receiver.wait_for(1).await;
    task.abort();
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(*polls.lock().unwrap(), 4);
    let mut body = receiver.bodies.lock().unwrap()[0].clone();
    let time = body["time"].take();
    let time = time.as_str().unwrap();
    assert!(*time >= *start && *time <= *rfc3339_utc(std::time::SystemTime::now()));
    assert_eq!(
        body,
        json!({"event": "message.incoming", "account": "Account 1", "profile": "default",
            "service": "WA", "chat": "Alice", "phone": "", "text": "new", "unread": 3, "time": null})
    );
}

#[tokio::test]
async fn webhook_sends_its_secret_and_ignores_redirects() {
    use axum::{http::HeaderMap, response::Redirect};
    use wadesk::webhooks::watcher::send_webhook_event;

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

    let client = webhook_client().unwrap();
    let payload = payload("Alice");
    let sent = send_webhook_event(&client, &url, "hook-secret", "default", &payload).await;
    let err = sent.expect_err("a redirect is not a delivery");
    assert_eq!((err.reason.as_str(), err.retry), ("HTTP 307", false));
    assert_eq!(*hits.lock().unwrap(), [("hook", "hook-secret".to_string())]);
}
