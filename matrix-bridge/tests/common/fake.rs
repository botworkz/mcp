//! A homeserver that is none: it answers a sync with whatever a case gives it.
//! It is for what a real homeserver will not make or send on: answers that
//! are not as they should be, errors, and sizes.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::http::{HttpServer, Reply, Request, decode};
use super::sleep;

pub const SERVER: &str = "s.example";
pub const SLOT: &str = "tester";
pub const ME: &str = "@tester:s.example";
/// The user.
pub const ANN: &str = "@ann:s.example";
/// Nobody's.
pub const BOT: &str = "@bot:s.example";
pub const ROOM: &str = "!main:s.example";
pub const MAX_MEDIA: usize = 1000;
pub const MAX_PUSH: usize = 2000;
pub const MAX_BODY: usize = 400000;
pub const MAX_LINE: usize = 50000;

/// An answer of a sync, by its place and the limit of a timeline it asks for.
pub type Sized = Arc<dyn Fn(Option<&str>, Option<i64>) -> Option<(u16, Vec<u8>)> + Send + Sync>;

/// What the homeserver knows and has been asked. A sync from the start says
/// that there is one room. One from a place waits for what a case gives it,
/// and says that nothing happened if nothing comes.
#[derive(Default)]
pub struct State {
    /// Answers to the next syncs: status, body, and the events of the room's
    /// history that it has.
    pub given: VecDeque<(u16, Vec<u8>, Vec<String>)>,
    /// The place a sync from the start gives.
    pub batch: u64,
    /// place -> the answer every sync from there gets.
    pub broken: HashMap<String, (u16, Vec<u8>)>,
    /// Syncs from the start.
    pub starts: usize,
    /// (time, place) of every sync from a place.
    pub asked: Vec<(Instant, String)>,
    /// Which of those were told to wait.
    pub refused: Vec<usize>,
    /// Contents of the messages the bridge posted.
    pub sent: Vec<Value>,
    /// id -> (bytes, whether to say how long it is).
    pub media: HashMap<String, (Vec<u8>, bool)>,
    pub polling: bool,
    /// Every request is answered 500.
    pub down: bool,
    /// When each sync from the start was asked for.
    pub started: Vec<Instant>,
    /// The answer every sync from a place gets.
    pub all_broken: Option<(u16, Vec<u8>)>,
    /// What is answered a message posted is very long.
    pub big_answers: bool,
    /// (place, limit of a timeline) -> an answer, or None for the usual.
    pub sized: Option<Sized>,
    /// (place, limit) of every sync.
    pub limits: Vec<(Option<String>, Option<i64>)>,
    /// The room's history, the oldest first, each event as its text.
    pub room: Vec<String>,
    /// How often the room's history was asked for.
    pub history_asked: usize,
    /// The room's history is answered 500.
    pub history_broken: bool,
    /// The events said to have been read.
    pub receipts: Vec<String>,
    /// Seconds until that is answered.
    pub receipt_wait: f64,
    /// It is answered 500.
    pub receipt_broken: bool,
    /// The ids of the events asked for one by one.
    pub fetched: Vec<String>,
    /// Seconds an event asked for one by one takes to be answered.
    pub event_wait: f64,
    /// (room, type, content) of every event the bridge posted.
    pub posted: Vec<(String, String, Value)>,
    /// (root, limit) of every thread whose replies were asked for.
    pub threads_asked: Vec<(String, usize)>,
    /// Seconds a thread's replies take to be answered.
    pub thread_wait: f64,
}

struct Shared {
    st: Mutex<State>,
    cv: Condvar,
}

pub struct Fake {
    pub url: String,
    shared: Arc<Shared>,
    http: HttpServer,
}

fn internal_error() -> Reply {
    Reply::json(
        500,
        &json!({"errcode": "M_UNKNOWN", "error": "Internal server error"}),
    )
}

impl Fake {
    pub fn new() -> Fake {
        let shared = Arc::new(Shared {
            st: Mutex::new(State {
                batch: 1,
                ..State::default()
            }),
            cv: Condvar::new(),
        });
        let s = shared.clone();
        let http = HttpServer::start(Arc::new(move |r: &Request| handle(&s, r)));
        Fake {
            url: format!("http://127.0.0.1:{}", http.port),
            shared,
            http,
        }
    }

    pub fn st(&self) -> MutexGuard<'_, State> {
        self.shared.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// An answer to the next sync from a place. The events are the ones in it
    /// that the room's history is to have.
    pub fn give_with(&self, body: Vec<u8>, status: u16, events: Vec<String>) {
        self.st().given.push_back((status, body, events));
        self.shared.cv.notify_all();
    }

    pub fn give(&self, body: impl Into<Vec<u8>>) {
        self.give_with(body.into(), 200, Vec::new());
    }

    pub fn give_json(&self, body: Value, status: u16) {
        self.give_with(body.to_string().into_bytes(), status, Vec::new());
    }

    pub fn next_batch(&self) -> String {
        let mut st = self.st();
        st.batch += 1;
        st.batch.to_string()
    }

    /// A sync in which these events are said in the room.
    pub fn say(&self, events: &[Ev]) {
        self.say_limited(events, false);
    }

    pub fn say_limited(&self, events: &[Ev], limited: bool) {
        let whole = events.iter().filter_map(Ev::in_room).collect();
        let text: Vec<String> = events.iter().map(Ev::text).collect();
        let body = format!(
            r#"{{"next_batch": "{}", "rooms": {{"join": {{"{ROOM}": {{"timeline": {{"limited": {limited}, "events": [{}]}}}}}}}}}}"#,
            self.next_batch(),
            text.join(",")
        );
        self.give_with(body.into_bytes(), 200, whole);
    }

    /// These events are said in the room, and the sync that should have them
    /// only has a place that is past them.
    pub fn skip(&self, events: &[Value]) {
        self.st().room.extend(events.iter().map(|e| e.to_string()));
        let batch = self.next_batch();
        self.give_json(json!({"next_batch": batch}), 200);
    }

    /// Adds an event to the room's history alone.
    pub fn in_room(&self, event: &Value) {
        self.st().room.push(event.to_string());
    }

    pub fn clear_polling(&self) {
        self.st().polling = false;
    }

    /// Whether a sync from a place is asked for within `wait` seconds.
    pub fn wait_polling(&self, wait: f64) -> bool {
        let deadline = Instant::now() + Duration::from_secs_f64(wait);
        let mut st = self.st();
        while !st.polling {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            st = self
                .shared
                .cv
                .wait_timeout(st, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        true
    }

    pub fn stop(&self) {
        self.http.stop();
    }
}

impl Default for Fake {
    fn default() -> Self {
        Fake::new()
    }
}

/// An event of a sync: as JSON, or as the text it is to stand as in the answer.
pub enum Ev {
    J(Value),
    /// Text that is in the room's history as it is, if it is an object.
    Raw(String),
    /// Text, and the text it is in the room's history as.
    RawRoom(String, String),
}

impl Ev {
    fn text(&self) -> String {
        match self {
            Ev::J(v) => v.to_string(),
            Ev::Raw(t) | Ev::RawRoom(t, _) => t.clone(),
        }
    }

    fn in_room(&self) -> Option<String> {
        match self {
            Ev::J(v) => v.is_object().then(|| v.to_string()),
            Ev::Raw(t) => t.starts_with('{').then(|| t.clone()),
            Ev::RawRoom(_, r) => Some(r.clone()),
        }
    }
}

impl From<Value> for Ev {
    fn from(v: Value) -> Ev {
        Ev::J(v)
    }
}

fn sync(shared: &Shared, since: Option<String>, limit: Option<i64>) -> Reply {
    let mut st = shared.st.lock().unwrap_or_else(|e| e.into_inner());
    st.limits.push((since.clone(), limit));
    let answer = st
        .sized
        .clone()
        .and_then(|sized| sized(since.as_deref(), limit));
    if let Some((status, body)) = answer {
        match &since {
            None => {
                st.starts += 1;
                st.started.push(Instant::now());
            }
            Some(since) => {
                st.asked.push((Instant::now(), since.clone()));
                st.polling = true;
                shared.cv.notify_all();
            }
        }
        return Reply::bytes(status, body);
    }
    let Some(since) = since else {
        st.starts += 1;
        st.started.push(Instant::now());
        let alias = json!({"type": "m.room.canonical_alias", "state_key": "",
                           "content": {"alias": format!("#main:{SERVER}")}});
        let body = json!({"next_batch": st.batch.to_string(),
                          "rooms": {"join": {ROOM: {"state": {"events": [alias]}}}}});
        return Reply::json(200, &body);
    };
    st.asked.push((Instant::now(), since.clone()));
    st.polling = true;
    shared.cv.notify_all();
    if st.broken.contains_key(&since) || st.all_broken.is_some() {
        let (status, body) = st
            .broken
            .get(&since)
            .or(st.all_broken.as_ref())
            .cloned()
            .unwrap();
        drop(st);
        sleep(0.2);
        return Reply::bytes(status, body);
    }
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        if let Some((status, body, events)) = st.given.pop_front() {
            // What a sync has is in the room by then, and not before.
            for event in events {
                if !st.room.contains(&event) {
                    st.room.push(event);
                }
            }
            if status == 429 {
                let n = st.asked.len() - 1;
                st.refused.push(n);
            }
            return Reply::bytes(status, body);
        }
        let now = Instant::now();
        if now >= deadline {
            return Reply::json(200, &json!({"next_batch": since}));
        }
        st = shared
            .cv
            .wait_timeout(st, deadline - now)
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
}

fn handle(shared: &Shared, r: &Request) -> Reply {
    let lock = || shared.st.lock().unwrap_or_else(|e| e.into_inner());
    let down = lock().down;
    let path = r.path();
    if down {
        if path.contains("/sync") && !r.target.contains("since=") {
            lock().started.push(Instant::now());
        }
        return internal_error();
    }
    match r.method.as_str() {
        "GET" => {
            if path == "/_matrix/client/v3/sync" {
                let filter: Value = r
                    .query("filter")
                    .map(|f| serde_json::from_str(&f).expect("a filter of JSON"))
                    .unwrap_or(json!({}));
                let limit = filter["room"]["timeline"]["limit"].as_i64();
                return sync(shared, r.query("since"), limit);
            }
            if path.contains("/media/download/") {
                let id = decode(path.rsplit('/').next().unwrap());
                let (data, length) = lock().media[&id].clone();
                return Reply::Answer {
                    status: 200,
                    ctype: "application/octet-stream".into(),
                    body: data,
                    length,
                };
            }
            if path.ends_with("/messages") {
                let mut st = lock();
                st.history_asked += 1;
                if st.history_broken {
                    return internal_error();
                }
                // Backwards from the end, or from where the page before ended.
                let upto: usize = r
                    .query("from")
                    .map(|f| f.parse().unwrap())
                    .unwrap_or(st.room.len());
                let limit: usize = r.query("limit").map_or(10, |l| l.parse().unwrap());
                let start = upto.saturating_sub(limit);
                let chunk: Vec<&str> = st.room[start..upto]
                    .iter()
                    .rev()
                    .map(String::as_str)
                    .collect();
                let mut page = format!(r#"{{"chunk": [{}], "start": "{upto}""#, chunk.join(","));
                if start > 0 {
                    page.push_str(&format!(r#", "end": "{start}""#));
                }
                page.push('}');
                return Reply::bytes(200, page.into_bytes());
            }
            if path.contains("/relations/") && path.ends_with("/m.thread") {
                // A thread's replies in the room's history, the newest first.
                let root = decode(path.rsplit('/').nth(1).unwrap());
                let limit: usize = r.query("limit").map_or(5, |l| l.parse().unwrap());
                let wait = {
                    let mut st = lock();
                    st.threads_asked.push((root.clone(), limit));
                    st.thread_wait
                };
                sleep(wait);
                let st = lock();
                let chunk: Vec<Value> = st
                    .room
                    .iter()
                    .rev()
                    .filter_map(|e| serde_json::from_str::<Value>(e).ok())
                    .filter(|e| {
                        let relates = &e["content"]["m.relates_to"];
                        relates["rel_type"] == "m.thread" && relates["event_id"] == root.as_str()
                    })
                    .take(limit)
                    .collect();
                return Reply::json(200, &json!({"chunk": chunk}));
            }
            if path.contains("/event/") {
                // An event of the room's history, by its id.
                let id = decode(path.rsplit('/').next().unwrap());
                let wait = {
                    let mut st = lock();
                    st.fetched.push(id.clone());
                    st.event_wait
                };
                sleep(wait);
                let st = lock();
                let found = st.room.iter().find(|e| {
                    serde_json::from_str::<Value>(e).is_ok_and(|e| e["event_id"] == id.as_str())
                });
                if let Some(event) = found {
                    return Reply::bytes(200, event.clone().into_bytes());
                }
                return Reply::json(
                    404,
                    &json!({"errcode": "M_NOT_FOUND", "error": "Event not found"}),
                );
            }
            if path.ends_with("/joined_rooms") {
                return Reply::json(200, &json!({"joined_rooms": [ROOM]}));
            }
            if path.contains("/directory/room/") {
                return Reply::json(200, &json!({"room_id": ROOM}));
            }
            Reply::json(
                404,
                &json!({"errcode": "M_NOT_FOUND", "error": "Not found"}),
            )
        }
        "POST" => {
            if path.contains("/receipt/m.read/") {
                let id = decode(path.rsplit('/').next().unwrap());
                let (wait, broken) = {
                    let mut st = lock();
                    st.receipts.push(id);
                    (st.receipt_wait, st.receipt_broken)
                };
                sleep(wait);
                if broken {
                    return internal_error();
                }
            }
            if path == "/_matrix/media/v3/upload" {
                return Reply::json(200, &json!({"content_uri": "mxc://fake/upload"}));
            }
            if path.contains("/join/") {
                return Reply::json(200, &json!({"room_id": ROOM}));
            }
            Reply::json(200, &json!({}))
        }
        "PUT" => {
            if let Some((room, kind)) = path
                .strip_prefix("/_matrix/client/v3/rooms/")
                .and_then(|rest| rest.split_once("/send/"))
                .and_then(|(room, rest)| Some((decode(room), decode(rest.split_once('/')?.0))))
            {
                let content: Value = serde_json::from_slice(&r.body).expect("an event of JSON");
                let mut st = lock();
                st.posted.push((room, kind.clone(), content));
                if kind != "m.room.message" {
                    let n = st.posted.len();
                    return Reply::json(200, &json!({"event_id": format!("$posted{n}")}));
                }
            }
            if path.contains("/send/m.room.message/") {
                let mut st = lock();
                st.sent
                    .push(serde_json::from_slice(&r.body).expect("a message of JSON"));
                if st.big_answers {
                    return Reply::json(
                        200,
                        &json!({"event_id": "$sent", "more": "x".repeat(MAX_BODY * 3)}),
                    );
                }
                return Reply::json(200, &json!({"event_id": format!("$sent{}", st.sent.len())}));
            }
            Reply::json(200, &json!({}))
        }
        _ => Reply::json(
            404,
            &json!({"errcode": "M_NOT_FOUND", "error": "Not found"}),
        ),
    }
}

static COUNTER: AtomicU64 = AtomicU64::new(1);

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

/// A message of ann, now.
pub fn said(body: &str) -> Value {
    said_with(body, ANN, None, json!({}))
}

/// A message, with more in its content.
pub fn said_with(body: &str, sender: &str, ts: Option<Value>, more: Value) -> Value {
    let mut content = json!({"msgtype": "m.text", "body": body});
    for (k, v) in more.as_object().into_iter().flatten() {
        content[k] = v.clone();
    }
    json!({
        "type": "m.room.message",
        "event_id": format!("$e{}", COUNTER.fetch_add(1, Ordering::Relaxed)),
        "sender": sender,
        "origin_server_ts": ts.unwrap_or(json!(now_ms())),
        "content": content,
    })
}

/// A message of `sender` in the thread of `root`, its fallback answering
/// `latest`.
pub fn in_thread(body: &str, sender: &str, root: &str, latest: &str) -> Value {
    said_with(
        body,
        sender,
        None,
        json!({"m.relates_to": {"rel_type": "m.thread", "event_id": root,
                                "is_falling_back": true,
                                "m.in_reply_to": {"event_id": latest}}}),
    )
}

/// A reaction of `sender` with `key` to the event `to`, now.
pub fn reacted(sender: &str, to: &str, key: &str) -> Value {
    reaction_with(
        sender,
        json!({"m.relates_to": {"rel_type": "m.annotation", "event_id": to, "key": key}}),
    )
}

/// A reaction with this content.
pub fn reaction_with(sender: &str, content: Value) -> Value {
    json!({
        "type": "m.reaction",
        "event_id": format!("$r{}", COUNTER.fetch_add(1, Ordering::Relaxed)),
        "sender": sender,
        "origin_server_ts": now_ms(),
        "content": content,
    })
}

/// The text of a message in which a list is in a list, and so on.
pub fn nested(depth: usize) -> String {
    let event = said_with(
        &format!("@{SLOT} with a list in a list"),
        ANN,
        None,
        json!({"deep": 0}),
    )
    .to_string();
    assert!(event.contains(r#""deep":0"#));
    event.replace(
        r#""deep":0"#,
        &format!(r#""deep":{}{}"#, "[".repeat(depth), "]".repeat(depth)),
    )
}
