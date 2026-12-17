//! A small Matrix client for the tests: the other people in the rooms.
//!
//! It is no part of the bridge, and is written apart from it so that the
//! tests hold the bridge to the protocol and not to itself.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

use super::http::encode as q;

#[derive(Debug)]
pub struct MatrixError {
    pub status: u16,
    pub body: Value,
}

pub fn request(
    url: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
    token: Option<&str>,
    raw: Option<(Vec<u8>, &str)>,
) -> Result<Value, MatrixError> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .unwrap();
    let mut req = client.request(method.parse().unwrap(), format!("{url}{path}"));
    if let Some((data, ctype)) = raw {
        req = req.header("Content-Type", ctype).body(data);
    } else if let Some(body) = body {
        req = req
            .header("Content-Type", "application/json")
            .body(body.to_string());
    }
    if let Some(token) = token {
        req = req.header("Authorization", format!("Bearer {token}"));
    }
    let response = req
        .send()
        .unwrap_or_else(|e| panic!("{method} {path}: {e}"));
    let status = response.status().as_u16();
    let text = response.bytes().unwrap_or_default();
    let value: Option<Value> = if text.is_empty() {
        Some(json!({}))
    } else {
        serde_json::from_slice(&text).ok()
    };
    if status >= 400 {
        return Err(MatrixError {
            status,
            body: value.unwrap_or(json!({})),
        });
    }
    Ok(value.unwrap_or_else(|| panic!("{method} {path}: no JSON: {text:?}")))
}

/// Makes an account, and gives the server's answer: its id and a token.
pub fn register(url: &str, name: &str, password: &str, token: &str) -> Value {
    let mut body = json!({"username": name, "password": password, "inhibit_login": false});
    for _ in 0..4 {
        match request(
            url,
            "POST",
            "/_matrix/client/v3/register",
            Some(&body),
            None,
            None,
        ) {
            Ok(answer) => return answer,
            Err(e) if e.status == 401 && e.body.get("flows").is_some() => {
                let done: Vec<&Value> = e.body["completed"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .collect();
                let stage = e.body["flows"][0]["stages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|s| !done.contains(s))
                    .unwrap()
                    .clone();
                let mut auth = json!({"type": stage, "session": e.body.get("session")});
                if stage == "m.login.registration_token" {
                    auth["token"] = json!(token);
                }
                body["auth"] = auth;
            }
            Err(e) => panic!("registering {name}: {e:?}"),
        }
    }
    panic!("registration did not complete");
}

pub struct Client {
    pub url: String,
    pub token: String,
    pub me: String,
    pub server: String,
    txn: AtomicU64,
}

impl Client {
    pub fn new(url: &str, creds: &Value) -> Client {
        let me = creds["user_id"].as_str().unwrap().to_string();
        Client {
            url: url.to_string(),
            token: creds["access_token"].as_str().unwrap().to_string(),
            server: me.split_once(':').unwrap().1.to_string(),
            me,
            txn: AtomicU64::new(0),
        }
    }

    pub fn saved(url: &str, dir: &Path, name: &str) -> Client {
        let text = std::fs::read_to_string(dir.join(format!("{name}.json"))).unwrap();
        Client::new(url, &serde_json::from_str(&text).unwrap())
    }

    pub fn try_call(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, MatrixError> {
        request(&self.url, method, path, body, Some(&self.token), None)
    }

    pub fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Value {
        self.try_call(method, path, body)
            .unwrap_or_else(|e| panic!("{method} {path}: {e:?}"))
    }

    pub fn resolve(&self, alias: &str) -> String {
        let path = format!(
            "/_matrix/client/v3/directory/room/{}",
            q(&format!("{alias}:{}", self.server))
        );
        self.call("GET", &path, None)["room_id"]
            .as_str()
            .unwrap()
            .to_string()
    }

    pub fn join(&self, room: &str) -> String {
        let path = format!("/_matrix/client/v3/join/{}", q(room));
        self.call("POST", &path, Some(&json!({})))["room_id"]
            .as_str()
            .unwrap()
            .to_string()
    }

    pub fn create_room(&self, body: Value) -> String {
        self.call("POST", "/_matrix/client/v3/createRoom", Some(&body))["room_id"]
            .as_str()
            .unwrap()
            .to_string()
    }

    pub fn send(&self, room_id: &str, content: Value) -> String {
        let n = self.txn.fetch_add(1, Ordering::Relaxed) + 1;
        let txn = format!("{}-{n}", super::fake::now_ms());
        let path = format!(
            "/_matrix/client/v3/rooms/{}/send/m.room.message/{txn}",
            q(room_id)
        );
        self.call("PUT", &path, Some(&content))["event_id"]
            .as_str()
            .unwrap()
            .to_string()
    }

    /// Posts text. Who it names with @name is mentioned, as clients do.
    pub fn send_text(&self, room_id: &str, text: &str) -> String {
        let re = fancy_regex::Regex::new(r"(?<![\w@/])@([a-z][a-z0-9_-]*)\b").unwrap();
        let named: BTreeSet<String> = re
            .captures_iter(text)
            .map(|c| format!("@{}:{}", &c.unwrap()[1], self.server))
            .collect();
        self.send(
            room_id,
            json!({"msgtype": "m.text", "body": text, "m.mentions": {"user_ids": named}}),
        )
    }

    pub fn send_image(&self, room_id: &str, path: &Path, caption: &str) -> String {
        let data = std::fs::read(path).unwrap();
        let mime = mime_guess::from_path(path)
            .first_raw()
            .unwrap_or("application/octet-stream");
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let size = data.len();
        let upload = request(
            &self.url,
            "POST",
            &format!("/_matrix/media/v3/upload?filename={}", q(&name)),
            None,
            Some(&self.token),
            Some((data, mime)),
        )
        .unwrap();
        let mxc = upload["content_uri"].as_str().unwrap();
        let kind = if mime.starts_with("image/") {
            "m.image"
        } else {
            "m.file"
        };
        let body = if caption.is_empty() { &name } else { caption };
        self.send(
            room_id,
            json!({"msgtype": kind, "body": body, "filename": name, "url": mxc,
                   "info": {"mimetype": mime, "size": size}}),
        )
    }

    /// The contents of the last messages of sender in a room, newest first.
    pub fn last(&self, room_id: &str, sender: &str, count: usize) -> Vec<Value> {
        let r = self.call(
            "GET",
            &format!(
                "/_matrix/client/v3/rooms/{}/messages?dir=b&limit=30",
                q(room_id)
            ),
            None,
        );
        r["chunk"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["type"] == "m.room.message" && e["sender"] == sender)
            .map(|e| e["content"].clone())
            .take(count)
            .collect()
    }

    /// The body of the last message of sender in a room.
    pub fn last_body(&self, room_id: &str, sender: &str) -> String {
        let last = self.last(room_id, sender, 1);
        last.first()
            .and_then(|c| c["body"].as_str())
            .unwrap_or_default()
            .to_string()
    }

    /// The direct room with peer, made if there's none.
    pub fn dm_room(&self, peer: &str) -> String {
        let path = format!(
            "/_matrix/client/v3/user/{}/account_data/m.direct",
            q(&self.me)
        );
        let mut direct = self.try_call("GET", &path, None).unwrap_or(json!({}));
        let joined = self.call("GET", "/_matrix/client/v3/joined_rooms", None);
        let joined = joined["joined_rooms"].as_array().unwrap();
        for room in direct[peer].as_array().into_iter().flatten() {
            if joined.contains(room) {
                return room.as_str().unwrap().to_string();
            }
        }
        let room_id = self.create_room(
            json!({"is_direct": true, "invite": [peer], "preset": "trusted_private_chat"}),
        );
        if !direct[peer].is_array() {
            direct[peer] = json!([]);
        }
        direct[peer].as_array_mut().unwrap().push(json!(room_id));
        self.call("PUT", &path, Some(&direct));
        room_id
    }

    /// The joined room of this name.
    pub fn room_named(&self, name: &str) -> String {
        let joined = self.call("GET", "/_matrix/client/v3/joined_rooms", None);
        for room in joined["joined_rooms"].as_array().unwrap() {
            let room = room.as_str().unwrap();
            let path = format!("/_matrix/client/v3/rooms/{}/state/m.room.name", q(room));
            if let Ok(found) = self.try_call("GET", &path, None)
                && found["name"] == name
            {
                return room.to_string();
            }
        }
        panic!("no room is called {name}");
    }
}
