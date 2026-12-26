//! A homeserver in the test that keeps rooms as one does: accounts with
//! tokens, rooms with their state, members, aliases and timelines, direct
//! chats in account data, media, and syncs from places in one stream of
//! events. A sync from a place waits for what comes, gives only what came
//! since, and gives a room the account has just joined with its last
//! messages; one that would have more of a room than it asks for has the
//! newest and says it is `limited`. It can go away and come back on the same
//! port with all it had, as a server that is restarted.
//!
//! It has no registration and no login: accounts are made by the test.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use super::http::{HttpServer, Reply, Request};

struct Room {
    /// (stream position, event), the oldest first.
    events: Vec<(u64, Value)>,
    /// (type, state key) -> the event.
    state: Vec<((String, String), Value)>,
    /// user -> (membership, the position it changed at).
    members: HashMap<String, (String, u64)>,
}

impl Room {
    fn state_of(&self, kind: &str, key: &str) -> Option<&Value> {
        self.state
            .iter()
            .find(|((k, s), _)| k == kind && s == key)
            .map(|(_, e)| e)
    }

    fn membership(&self, user: &str) -> Option<(&str, u64)> {
        self.members.get(user).map(|(m, p)| (m.as_str(), *p))
    }
}

#[derive(Default)]
struct State {
    pos: u64,
    down: bool,
    ids: u64,
    /// token -> user id
    tokens: HashMap<String, String>,
    rooms: indexmap::IndexMap<String, Room>,
    aliases: HashMap<String, String>,
    /// user -> type -> (position, content)
    account_data: HashMap<String, indexmap::IndexMap<String, (u64, Value)>>,
    /// (user, room, type) -> content
    room_data: HashMap<(String, String, String), Value>,
    /// id -> (bytes, content type)
    media: HashMap<String, (Vec<u8>, String)>,
}

struct Shared {
    server: String,
    st: Mutex<State>,
    cv: Condvar,
}

pub struct Model {
    pub url: String,
    pub server_name: String,
    shared: Arc<Shared>,
    http: HttpServer,
}

fn error(status: u16, code: &str, text: &str) -> Reply {
    Reply::json(status, &json!({"errcode": code, "error": text}))
}

fn now_ms() -> i64 {
    super::fake::now_ms()
}

impl Model {
    pub fn new(server_name: &str) -> Model {
        let shared = Arc::new(Shared {
            server: server_name.to_string(),
            st: Mutex::new(State::default()),
            cv: Condvar::new(),
        });
        let s = shared.clone();
        let http = HttpServer::start(Arc::new(move |r: &Request| handle(&s, r)));
        Model {
            url: format!("http://127.0.0.1:{}", http.port),
            server_name: server_name.to_string(),
            shared,
            http,
        }
    }

    /// Makes an account, and gives what a login would: its id and a token.
    pub fn account(&self, name: &str) -> Value {
        let user_id = format!("@{name}:{}", self.server_name);
        let token = format!("token-{name}-{}", now_ms());
        self.shared
            .st
            .lock()
            .unwrap()
            .tokens
            .insert(token.clone(), user_id.clone());
        json!({"user_id": user_id, "access_token": token, "device_id": format!("D{name}")})
    }

    /// The server goes away: nothing listens, and what was open is closed.
    pub fn stop(&self) {
        self.shared.st.lock().unwrap().down = true;
        self.shared.cv.notify_all();
        self.http.stop();
    }

    /// And comes back, with all it had.
    pub fn start(&self) {
        self.shared.st.lock().unwrap().down = false;
        self.http.restart();
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl State {
    fn id(&mut self, prefix: &str, server: &str) -> String {
        self.ids += 1;
        if server.is_empty() {
            format!("{prefix}{}", self.ids)
        } else {
            format!("{prefix}{}:{server}", self.ids)
        }
    }

    /// Adds an event to a room: a state event if it has a state key.
    fn add(&mut self, server: &str, room_id: &str, mut event: Value) -> String {
        let event_id = self.id("$ev", "");
        self.pos += 1;
        let pos = self.pos;
        event["event_id"] = json!(event_id);
        event["origin_server_ts"] = json!(now_ms());
        event["room_id"] = json!(room_id);
        let _ = server;
        let room = self.rooms.get_mut(room_id).expect("a room");
        if let Some(key) = event.get("state_key").and_then(Value::as_str) {
            let kind = event["type"].as_str().unwrap().to_string();
            let key = key.to_string();
            if kind == "m.room.member" {
                let membership = event["content"]["membership"].as_str().unwrap().to_string();
                room.members.insert(key.clone(), (membership, pos));
            }
            room.state
                .retain(|(k, _)| *k != (kind.clone(), key.clone()));
            room.state.push(((kind, key), event.clone()));
        }
        room.events.push((pos, event));
        event_id
    }

    fn resolve(&self, id_or_alias: &str) -> Option<String> {
        if id_or_alias.starts_with('#') {
            self.aliases.get(id_or_alias).cloned()
        } else {
            self.rooms
                .contains_key(id_or_alias)
                .then(|| id_or_alias.to_string())
        }
    }

    fn joined(&self, user: &str, room_id: &str) -> bool {
        self.rooms
            .get(room_id)
            .and_then(|r| r.membership(user))
            .is_some_and(|(m, _)| m == "join")
    }
}

fn state_event(kind: &str, key: &str, sender: &str, content: Value) -> Value {
    json!({"type": kind, "state_key": key, "sender": sender, "content": content})
}

fn create_room(shared: &Shared, st: &mut State, user: &str, body: &Value) -> Reply {
    let server = &shared.server;
    let alias = body["room_alias_name"]
        .as_str()
        .map(|a| format!("#{a}:{server}"));
    if let Some(alias) = &alias
        && st.aliases.contains_key(alias)
    {
        return error(400, "M_ROOM_IN_USE", "Room alias already taken");
    }
    let room_id = st.id("!r", server);
    st.rooms.insert(
        room_id.clone(),
        Room {
            events: Vec::new(),
            state: Vec::new(),
            members: HashMap::new(),
        },
    );
    let public = body["preset"] == "public_chat";
    let add = |st: &mut State, e: Value| {
        st.add(server, &room_id, e);
    };
    add(
        st,
        state_event("m.room.create", "", user, json!({"creator": user})),
    );
    add(
        st,
        state_event("m.room.member", user, user, json!({"membership": "join"})),
    );
    add(
        st,
        state_event(
            "m.room.join_rules",
            "",
            user,
            json!({"join_rule": if public { "public" } else { "invite" }}),
        ),
    );
    if let Some(alias) = &alias {
        st.aliases.insert(alias.clone(), room_id.clone());
        add(
            st,
            state_event("m.room.canonical_alias", "", user, json!({"alias": alias})),
        );
    }
    if let Some(name) = body["name"].as_str() {
        add(
            st,
            state_event("m.room.name", "", user, json!({"name": name})),
        );
    }
    if let Some(topic) = body["topic"].as_str() {
        add(
            st,
            state_event("m.room.topic", "", user, json!({"topic": topic})),
        );
    }
    for e in body["initial_state"].as_array().into_iter().flatten() {
        let kind = e["type"].as_str().unwrap();
        add(st, state_event(kind, "", user, e["content"].clone()));
    }
    let direct = body["is_direct"].as_bool().unwrap_or(false);
    for invitee in body["invite"].as_array().into_iter().flatten() {
        let invitee = invitee.as_str().unwrap();
        let mut content = json!({"membership": "invite"});
        if direct {
            content["is_direct"] = json!(true);
        }
        add(st, state_event("m.room.member", invitee, user, content));
    }
    shared.cv.notify_all();
    Reply::json(200, &json!({"room_id": room_id}))
}

/// The state an invited account is shown of a room.
fn invite_state(room: &Room, user: &str) -> Vec<Value> {
    let mut events: Vec<Value> = [
        "m.room.create",
        "m.room.join_rules",
        "m.room.canonical_alias",
        "m.room.name",
    ]
    .iter()
    .filter_map(|k| room.state_of(k, ""))
    .cloned()
    .collect();
    events.extend(room.state_of("m.room.member", user).cloned());
    events
        .into_iter()
        .map(|e| {
            json!({"type": e["type"], "state_key": e["state_key"], "sender": e["sender"],
                   "content": e["content"]})
        })
        .collect()
}

/// What a sync gives the account from `since`, or None if nothing came.
fn sync_answer(st: &State, user: &str, since: Option<u64>, limit: usize) -> Option<Value> {
    let mut join = Map::new();
    let mut invite = Map::new();
    let after = |pos: u64| since.is_none_or(|s| pos > s);
    for (room_id, room) in &st.rooms {
        match room.membership(user) {
            Some(("join", joined_at)) => {
                let fresh = after(joined_at);
                let events: Vec<&Value> = room
                    .events
                    .iter()
                    .filter(|(pos, _)| fresh || after(*pos))
                    .map(|(_, e)| e)
                    .collect();
                if events.is_empty() && !fresh {
                    continue;
                }
                let start = events.len().saturating_sub(limit);
                let mut entry = json!({"timeline": {
                    "events": events[start..], "limited": start > 0}});
                if fresh {
                    let state: Vec<&Value> = room.state.iter().map(|(_, e)| e).collect();
                    entry["state"] = json!({"events": state});
                }
                join.insert(room_id.clone(), entry);
            }
            Some(("invite", at)) if after(at) => {
                invite.insert(
                    room_id.clone(),
                    json!({"invite_state": {"events": invite_state(room, user)}}),
                );
            }
            _ => {}
        }
    }
    let account_data: Vec<Value> = st
        .account_data
        .get(user)
        .into_iter()
        .flatten()
        .filter(|(_, (pos, _))| after(*pos))
        .map(|(kind, (_, content))| json!({"type": kind, "content": content}))
        .collect();
    if since.is_some() && join.is_empty() && invite.is_empty() && account_data.is_empty() {
        return None;
    }
    Some(json!({
        "next_batch": st.pos.to_string(),
        "rooms": {"join": join, "invite": invite, "leave": {}},
        "account_data": {"events": account_data},
    }))
}

fn sync(shared: &Shared, r: &Request, user: &str) -> Reply {
    let limit = r
        .query("filter")
        .and_then(|f| serde_json::from_str::<Value>(&f).ok())
        .and_then(|f| f["room"]["timeline"]["limit"].as_u64())
        .unwrap_or(10) as usize;
    let since = match r.query("since") {
        None => None,
        Some(since) => match since.parse::<u64>() {
            Ok(n) => Some(n),
            Err(_) => return error(400, "M_INVALID_PARAM", "Invalid since token"),
        },
    };
    let wait = r
        .query("timeout")
        .and_then(|t| t.parse::<u64>().ok())
        .unwrap_or(0);
    let deadline = Instant::now() + Duration::from_millis(wait);
    let mut st = shared.lock();
    if since.is_some_and(|s| s > st.pos) {
        return error(400, "M_INVALID_PARAM", "Invalid since token");
    }
    loop {
        if st.down {
            return Reply::Close;
        }
        if let Some(answer) = sync_answer(&st, user, since, limit) {
            return Reply::json(200, &answer);
        }
        let now = Instant::now();
        if now >= deadline {
            let next = since.unwrap_or(st.pos);
            return Reply::json(200, &json!({"next_batch": next.to_string()}));
        }
        st = shared
            .cv
            .wait_timeout(st, deadline - now)
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
}

fn not_found() -> Reply {
    error(404, "M_NOT_FOUND", "Not found")
}

fn forbidden() -> Reply {
    error(403, "M_FORBIDDEN", "Not allowed")
}

fn handle(shared: &Shared, r: &Request) -> Reply {
    if shared.lock().down {
        return Reply::Close;
    }
    let seg = r.segments();
    let seg: Vec<&str> = seg.iter().map(String::as_str).collect();
    let method = r.method.as_str();
    if let ["_matrix", "client", "versions"] = seg[..] {
        return Reply::json(200, &json!({"versions": ["v1.11"]}));
    }
    let token = r
        .header("authorization")
        .and_then(|a| a.strip_prefix("Bearer "))
        .unwrap_or("");
    let Some(user) = shared.lock().tokens.get(token).cloned() else {
        return error(401, "M_UNKNOWN_TOKEN", "Unknown access token");
    };
    let body: Value = serde_json::from_slice(&r.body).unwrap_or(Value::Null);
    if let ["_matrix", "client", "v3", "sync"] = seg[..] {
        return sync(shared, r, &user);
    }
    let server = shared.server.as_str();
    let mut st = shared.lock();
    match (method, &seg[..]) {
        ("GET", ["_matrix", "client", "v3", "directory", "room", alias]) => {
            match st.aliases.get(*alias) {
                Some(room_id) => {
                    Reply::json(200, &json!({"room_id": room_id, "servers": [server]}))
                }
                None => error(404, "M_NOT_FOUND", "Room alias not found"),
            }
        }
        ("POST", ["_matrix", "client", "v3", "createRoom"]) => {
            create_room(shared, &mut st, &user, &body)
        }
        ("POST", ["_matrix", "client", "v3", "join", room]) => {
            let Some(room_id) = st.resolve(room) else {
                return not_found();
            };
            let room = &st.rooms[&room_id];
            let membership = room.membership(&user).map(|(m, _)| m.to_string());
            if membership.as_deref() == Some("join") {
                return Reply::json(200, &json!({"room_id": room_id}));
            }
            let public = room
                .state_of("m.room.join_rules", "")
                .is_some_and(|e| e["content"]["join_rule"] == "public");
            if !public && membership.as_deref() != Some("invite") {
                return forbidden();
            }
            st.add(
                server,
                &room_id,
                state_event("m.room.member", &user, &user, json!({"membership": "join"})),
            );
            shared.cv.notify_all();
            Reply::json(200, &json!({"room_id": room_id}))
        }
        (
            "PUT",
            [
                "_matrix",
                "client",
                "v3",
                "rooms",
                room_id,
                "send",
                kind,
                _txn,
            ],
        ) => {
            if !st.joined(&user, room_id) {
                return forbidden();
            }
            let event = json!({"type": kind, "sender": user, "content": body});
            let event_id = st.add(server, room_id, event);
            shared.cv.notify_all();
            Reply::json(200, &json!({"event_id": event_id}))
        }
        ("GET", ["_matrix", "client", "v3", "rooms", room_id, "messages"]) => {
            let Some(room) = st.rooms.get(*room_id) else {
                return not_found();
            };
            if room.membership(&user).is_none() {
                return forbidden();
            }
            // Backwards from the end, or from where the page before ended.
            let from = r
                .query("from")
                .and_then(|f| f.parse::<u64>().ok())
                .unwrap_or(u64::MAX);
            let limit = r
                .query("limit")
                .and_then(|l| l.parse::<usize>().ok())
                .unwrap_or(10);
            let older: Vec<&(u64, Value)> =
                room.events.iter().filter(|(pos, _)| *pos < from).collect();
            let start = older.len().saturating_sub(limit);
            let chunk: Vec<&Value> = older[start..].iter().rev().map(|(_, e)| e).collect();
            let mut page = json!({"chunk": chunk, "start": from.min(st.pos + 1).to_string()});
            if start > 0 {
                page["end"] = json!(older[start].0.to_string());
            }
            Reply::json(200, &page)
        }
        (
            "GET",
            [
                "_matrix",
                "client",
                "v3",
                "rooms",
                room_id,
                "state",
                kind,
                rest @ ..,
            ],
        ) => {
            let key = rest.first().copied().unwrap_or("");
            let Some(room) = st.rooms.get(*room_id) else {
                return not_found();
            };
            if room.membership(&user).is_none() {
                return forbidden();
            }
            match room.state_of(kind, key) {
                Some(event) => Reply::json(200, &event["content"]),
                None => not_found(),
            }
        }
        ("POST", ["_matrix", "client", "v3", "rooms", _, "receipt", ..]) => {
            Reply::json(200, &json!({}))
        }
        ("GET", ["_matrix", "client", "v3", "joined_rooms"]) => {
            let joined: Vec<&String> = st
                .rooms
                .keys()
                .filter(|room_id| st.joined(&user, room_id))
                .collect();
            Reply::json(200, &json!({"joined_rooms": joined}))
        }
        // An account's data for one room, which no sync here gives.
        (
            _,
            [
                "_matrix",
                "client",
                "v3",
                "user",
                owner,
                "rooms",
                room_id,
                "account_data",
                kind,
            ],
        ) => {
            if *owner != user {
                return forbidden();
            }
            let key = (user.clone(), room_id.to_string(), kind.to_string());
            if method == "PUT" {
                st.room_data.insert(key, body);
                return Reply::json(200, &json!({}));
            }
            match st.room_data.get(&key) {
                Some(content) => Reply::json(200, content),
                None => error(404, "M_NOT_FOUND", "Room account data not found"),
            }
        }
        (
            _,
            [
                "_matrix",
                "client",
                "v3",
                "user",
                owner,
                "account_data",
                kind,
            ],
        ) => {
            if *owner != user {
                return forbidden();
            }
            if method == "PUT" {
                st.pos += 1;
                let pos = st.pos;
                st.account_data
                    .entry(user.clone())
                    .or_default()
                    .insert(kind.to_string(), (pos, body));
                shared.cv.notify_all();
                return Reply::json(200, &json!({}));
            }
            match st.account_data.get(&user).and_then(|d| d.get(*kind)) {
                Some((_, content)) => Reply::json(200, content),
                None => error(404, "M_NOT_FOUND", "Account data not found"),
            }
        }
        ("POST", ["_matrix", "media", "v3", "upload"]) => {
            let id = st.id("m", "");
            let ctype = r
                .header("content-type")
                .unwrap_or("application/octet-stream")
                .to_string();
            st.media.insert(id.clone(), (r.body.clone(), ctype));
            Reply::json(200, &json!({"content_uri": format!("mxc://{server}/{id}")}))
        }
        ("GET", ["_matrix", "client", "v1", "media", "download", origin, id]) => {
            match st.media.get(*id).filter(|_| *origin == server) {
                Some((data, ctype)) => Reply::Answer {
                    status: 200,
                    ctype: ctype.clone(),
                    body: data.clone(),
                    length: true,
                },
                None => error(404, "M_NOT_FOUND", "Media not found"),
            }
        }
        _ => error(404, "M_UNRECOGNIZED", "Unrecognized request"),
    }
}
