use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatItem {
    pub name: String,
    pub unread: u32,
    #[serde(default)]
    pub preview: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WebhookPayload {
    pub event: String,
    pub account: String,
    pub profile: String,
    pub service: String,
    pub chat: String,
    #[serde(default)]
    pub phone: String,
    pub text: String,
    pub unread: u32,
    pub time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct WebhooksConfig {
    pub urls: Vec<String>,
}

impl WebhooksConfig {
    pub fn load_or_default(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }
}

/// Rereads webhooks.json while an editor may be saving it.
#[derive(Default)]
pub struct ConfigReader {
    missing: bool,
}

impl ConfigReader {
    /// None means keep the current settings: the file cannot be read, or has only just gone
    /// missing. Editors may delete a file to replace it, so only a second miss means no URLs.
    pub fn read(&mut self, path: &Path) -> Option<WebhooksConfig> {
        let read = std::fs::read(path);
        let missing = matches!(&read, Err(err) if err.kind() == std::io::ErrorKind::NotFound);
        let was_missing = std::mem::replace(&mut self.missing, missing);
        if missing {
            return was_missing.then(WebhooksConfig::default);
        }
        serde_json::from_slice(&read.ok()?).ok()
    }
}

/// How many unread states to remember per chat name.
const MAX_STATES: usize = 16;

/// Unread count and preview hash: the only things that tell chats with the same name apart.
type State = (u32, u64);

#[derive(Default)]
struct ChatHistory {
    /// Unread counts the last time this name was visible.
    counts: Vec<u32>,
    /// The most chats seen with this name at once.
    rows: usize,
    /// Unread states already seen and not known to have been read since.
    states: VecDeque<State>,
    /// The last poll that showed this name.
    last_poll: u64,
}

impl ChatHistory {
    /// Records the visible chats that share this name and returns those with new messages.
    fn update<'a>(&mut self, visible: &[&'a ChatItem], poll: u64) -> Vec<&'a ChatItem> {
        let was_away = self.last_poll + 1 < poll;
        self.last_poll = poll;
        self.rows = self.rows.max(visible.len());
        let unique = self.rows == 1;
        let all_visible = visible.len() == self.rows && self.counts.len() == self.rows;
        let state = |chat: &ChatItem| -> State {
            let mut hasher = DefaultHasher::new();
            chat.preview.hash(&mut hasher);
            (chat.unread, hasher.finish())
        };
        let (unread, read): (Vec<&ChatItem>, Vec<&ChatItem>) =
            visible.iter().partition(|chat| chat.unread > 0);

        // No badge means the chat was read, so an identical message may follow. The preview may
        // already be our reply; an empty one may only be a row that is still loading. For shared
        // names a different preview may be a namesake, and if one is or was out of view, even
        // the same preview proves nothing.
        let was_read = read.iter().any(|chat| {
            let preview = state(chat).1;
            (unique && !chat.preview.is_empty()) || self.states.iter().any(|seen| seen.1 == preview)
        });
        if was_read && all_visible {
            self.states.clear();
        }

        // Chats in a known state explain their own previous count. Only the rest can be new.
        let mut before = self.counts.clone();
        let mut fresh = Vec::new();
        for chat in &unread {
            if !self.states.contains(&state(chat)) {
                fresh.push(*chat);
            } else if let Some(i) = before.iter().position(|count| *count == chat.unread) {
                before.swap_remove(i);
            }
        }
        // Largest against largest: a pair that rose cannot be explained by swapped rows.
        fresh.sort_by_key(|chat| std::cmp::Reverse(chat.unread));
        before.sort_by_key(|count| std::cmp::Reverse(*count));
        let mut before = before.into_iter().chain(std::iter::repeat(0));
        let last_preview = self.states.back().map(|seen| seen.1);
        fresh.retain(|chat| {
            let count = before.next().unwrap_or(0);
            // Without a rise, new text means the chat was read and then got a message. An equal
            // count proves that only after an absence: in view, it is usually "typing…".
            let replaced = unique
                && !chat.preview.is_empty()
                && last_preview != Some(state(chat).1)
                && (chat.unread < count || was_away);
            chat.unread > count || replaced
        });

        for chat in &unread {
            let state = state(chat);
            self.states.retain(|seen| *seen != state);
            self.states.push_back(state);
        }
        while self.states.len() > MAX_STATES {
            self.states.pop_front();
        }
        self.counts = visible.iter().map(|chat| chat.unread).collect();
        fresh
    }
}

/// Finds new messages by comparing polls of the chat list. The list only holds the rows that
/// WhatsApp currently renders, so a missing chat keeps its last known state.
#[derive(Default)]
pub struct UnreadTracker {
    chats: HashMap<String, ChatHistory>,
    ready: bool,
    polls: u64,
    after_search: bool,
}

impl UnreadTracker {
    /// Records a poll made during a search. Its rows are results, not the chat list. While the
    /// box has text, the next poll is ignored too: results may linger just after it is cleared.
    /// Otherwise the page has already waited for them, and they are gone by the next poll.
    pub fn skip_search(&mut self, box_has_text: bool) {
        self.polls += 1;
        self.after_search = box_has_text;
    }

    /// Returns the chats with new messages. The list is still loading until a poll adds no
    /// names to the one before it; until then polls only build the baseline. An empty list
    /// counts as a poll that saw nothing.
    pub fn observe<'a>(&mut self, current: &'a [ChatItem]) -> Vec<&'a ChatItem> {
        self.polls += 1;
        if current.is_empty() || std::mem::take(&mut self.after_search) {
            return Vec::new();
        }
        let loaded = self.ready || current.iter().all(|c| self.chats.contains_key(&c.name));
        let mut fresh = Vec::new();
        let mut done = HashSet::new();
        for chat in current {
            if !done.insert(chat.name.as_str()) {
                continue;
            }
            let visible: Vec<_> = current.iter().filter(|c| c.name == chat.name).collect();
            let history = self.chats.entry(chat.name.clone()).or_default();
            fresh.extend(history.update(&visible, self.polls));
        }
        if !self.ready {
            self.ready = loaded;
            return Vec::new();
        }
        fresh
    }
}

/// Formats a time as RFC 3339 in UTC, for example `2026-12-26T05:17:58Z`.
pub fn rfc3339_utc(time: SystemTime) -> String {
    let secs = time
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    // Civil date from days, counted in 400-year eras that start on 1 March of year 0.
    let days = secs / 86_400 + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let shifted = (5 * day + 2) / 153;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        era * 400 + year + u64::from(month <= 2),
        month,
        day - (153 * shifted + 2) / 5 + 1,
        secs / 3_600 % 24,
        secs / 60 % 60,
        secs % 60
    )
}

/// Why one attempt failed. The reason is safe to log: it never holds the URL or the message.
#[derive(Debug)]
pub struct SendError {
    pub reason: String,
    pub retry: bool,
}

/// Mengirimkan event webhook ke endpoint HTTP dengan header X-Wadesk-Secret dan X-Wadesk-Profile
pub async fn send_webhook_event(
    client: &reqwest::Client,
    url: &str,
    secret: &str,
    profile_id: &str,
    payload: &WebhookPayload,
) -> Result<(), SendError> {
    let result = client
        .post(url)
        .header("Content-Type", "application/json")
        .header("X-Wadesk-Secret", secret)
        .header("X-Wadesk-Profile", profile_id)
        .json(payload)
        .timeout(Duration::from_secs(5))
        .send()
        .await;
    match result {
        Ok(response) if response.status().is_success() => Ok(()),
        Ok(response) => {
            let status = response.status();
            Err(SendError {
                reason: format!("HTTP {}", status.as_u16()),
                retry: status.is_server_error() || matches!(status.as_u16(), 408 | 425 | 429),
            })
        }
        // The error's own text contains the URL.
        Err(err) if err.is_builder() => Err(SendError {
            reason: "invalid URL or header".into(),
            retry: false,
        }),
        Err(err) => Err(SendError {
            reason: if err.is_timeout() {
                "timeout".into()
            } else {
                "connection failed".into()
            },
            retry: true,
        }),
    }
}

/// Waits between attempts, so an event is tried five times over about 80 seconds.
pub const RETRY_DELAYS: &[Duration] = &[
    Duration::from_secs(1),
    Duration::from_secs(4),
    Duration::from_secs(15),
    Duration::from_secs(60),
];

/// Events waiting per URL. New events are dropped while a queue is full.
pub const QUEUE_LIMIT: usize = 100;

struct Worker {
    queue: mpsc::Sender<Arc<WebhookPayload>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Delivers events in the background, in order, with one queue per URL. A receiver that is down
/// delays neither detection nor the other receivers.
pub struct WebhookSender {
    client: reqwest::Client,
    secret: String,
    delays: &'static [Duration],
    workers: HashMap<String, Worker>,
}

impl WebhookSender {
    pub fn new(client: reqwest::Client, secret: String, delays: &'static [Duration]) -> Self {
        Self {
            client,
            secret,
            delays,
            workers: HashMap::new(),
        }
    }

    /// Starts a queue for each new URL. A removed URL gets nothing more, not even queued events.
    pub fn set_urls(&mut self, urls: &[String]) {
        self.workers.retain(|url, _| urls.contains(url));
        for url in urls {
            if self.workers.contains_key(url) {
                continue;
            }
            let (queue, events) = mpsc::channel(QUEUE_LIMIT);
            let task = tokio::spawn(deliver_queue(
                self.client.clone(),
                url.clone(),
                self.secret.clone(),
                self.delays,
                events,
            ));
            self.workers.insert(url.clone(), Worker { queue, task });
        }
    }

    pub fn send(&self, payload: WebhookPayload) {
        let payload = Arc::new(payload);
        for worker in self.workers.values() {
            if worker.queue.try_send(payload.clone()).is_err() {
                eprintln!("Webhook event dropped: the receiver's queue is full");
            }
        }
    }
}

async fn deliver_queue(
    client: reqwest::Client,
    url: String,
    secret: String,
    delays: &'static [Duration],
    mut events: mpsc::Receiver<Arc<WebhookPayload>>,
) {
    while let Some(event) = events.recv().await {
        let mut delays = delays.iter();
        loop {
            let sent = send_webhook_event(&client, &url, &secret, &event.profile, &event).await;
            let Err(err) = sent else { break };
            match delays.next().filter(|_| err.retry) {
                Some(delay) => tokio::time::sleep(*delay).await,
                None => {
                    eprintln!("Webhook event not delivered: {}", err.reason);
                    break;
                }
            }
        }
    }
}

/// Redirect tidak diikuti: header secret akan ikut terkirim ke host tujuan redirect.
pub fn webhook_client() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent("WaDesk-Webhook-Watcher")
        .redirect(reqwest::redirect::Policy::none())
        .build()
}

/// Task latar belakang untuk polling unread chat dan mengirimkan webhook event ke URL terdaftar
pub async fn run_webhook_watcher_task(
    webhooks_file: std::path::PathBuf,
    secret: String,
    profile_id: String,
    account_name: String,
) {
    let client = match webhook_client() {
        Ok(client) => client,
        Err(err) => {
            eprintln!("Cannot start webhooks: {err}");
            return;
        }
    };

    let mut tracker = UnreadTracker::default();
    let mut sender = WebhookSender::new(client, secret, RETRY_DELAYS);
    let mut config = ConfigReader::default();
    let mut interval = tokio::time::interval(Duration::from_secs(4));
    let mut paused = false;

    loop {
        interval.tick().await;

        let Some(cfg) = config.read(&webhooks_file) else {
            continue;
        };
        sender.set_urls(&cfg.urls);
        if cfg.urls.is_empty() {
            continue;
        }

        let args = serde_json::json!({"report_search": true});
        let reply = crate::server::mcp::dispatch_tool_call("list_chats", args).await;
        // Count from the reply, so a slow page does not make the next poll follow at once.
        interval.reset();
        let Ok(val) = reply else {
            tracker.observe(&[]);
            continue;
        };
        if val["searching"] == true {
            let box_has_text = val["box_has_text"] == true;
            tracker.skip_search(box_has_text);
            if box_has_text && !paused {
                eprintln!("Webhooks paused: the WhatsApp search box contains text");
            }
            paused = box_has_text;
            continue;
        }
        let Ok(chats) = serde_json::from_value::<Vec<ChatItem>>(val) else {
            continue;
        };
        paused = false;
        let time = rfc3339_utc(SystemTime::now());
        for chat in tracker.observe(&chats) {
            sender.send(WebhookPayload {
                event: "message.incoming".to_string(),
                account: account_name.clone(),
                profile: profile_id.clone(),
                service: "WA".to_string(),
                chat: chat.name.clone(),
                phone: String::new(),
                text: chat.preview.clone(),
                unread: chat.unread,
                time: time.clone(),
            });
        }
    }
}
