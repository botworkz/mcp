//! The session's tools: `reply`, `post_image`, `react`, `room_history` and `rooms`.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use super::Bridge;
use super::record::HISTORY;
use crate::config::expand;
use crate::error::Error;
use crate::events::truthy;
use crate::matrix::Client;

/// The most letters a reaction the session sends has.
const MAX_KEY: usize = 32;

/// The id of a message the session names, as it gave it: `$` and some
/// letters, with no space in them.
fn message_id(value: Option<&Value>) -> Result<String, Error> {
    id_of("message_id", value)
}

/// As `message_id`, of the argument `name`.
fn id_of(name: &str, value: Option<&Value>) -> Result<String, Error> {
    let id = text_of(value).trim().to_string();
    if !id.starts_with('$')
        || id.len() < 2
        || id.len() > crate::events::MAX_EVENT_ID
        || id.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(Error::Other(format!(
            "{name} is not the id of a message (an event's message_id, \
             or the $… a line shows)"
        )));
    }
    Ok(id)
}

/// An optional id argument: none if it isn't given.
fn maybe_id(name: &str, value: Option<&Value>) -> Result<Option<String>, Error> {
    match value {
        Some(v) if truthy(v) => id_of(name, Some(v)).map(Some),
        _ => Ok(None),
    }
}

/// The reaction the session sends: some text (mostly an emoji), on one line
/// and not long.
fn reaction_key(value: Option<&Value>) -> Result<String, Error> {
    let key = text_of(value).trim().to_string();
    if key.is_empty() {
        return Err(Error::Other("no emoji".into()));
    }
    if key.chars().count() > MAX_KEY || key.chars().any(char::is_control) {
        return Err(Error::Other(format!(
            "the emoji is not one: at most {MAX_KEY} letters, on one line"
        )));
    }
    Ok(key)
}

/// A tool's argument as text.
fn text_of(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

/// `room_history`'s limit: 50 if none is given, and from one to all it keeps.
fn history_limit(value: Option<&Value>) -> Result<usize, Error> {
    let limit = match value {
        Some(v) if truthy(v) => match v {
            Value::Number(n) => n.as_f64().unwrap_or(50.0) as i64,
            Value::String(s) => s
                .trim()
                .parse()
                .map_err(|_| Error::Other(format!("not a number: {s}")))?,
            Value::Bool(_) => 1,
            other => return Err(Error::Other(format!("not a number: {other}"))),
        },
        _ => 50,
    };
    Ok(limit.clamp(1, HISTORY as i64) as usize)
}

impl Bridge {
    pub(super) fn client(&self) -> Result<Arc<Client>, Error> {
        self.st()
            .client
            .clone()
            .ok_or_else(|| Error::Other("not connected to the homeserver".into()))
    }

    /// chat_id ("#room", a name, a room id) -> the room to post to.
    pub(super) async fn target_room(&self, chat_id: &str) -> Result<String, Error> {
        let chat_id = chat_id.trim();
        let client = self.client()?;
        if !chat_id.starts_with(['#', '!']) {
            let peer = self.cfg.user_id(chat_id);
            if !self.cfg.is_human(&peer) {
                let mut names = self.cfg.human_names();
                names.sort();
                return Err(Error::Other(format!(
                    "direct messages only go to {}",
                    names.join(", ")
                )));
            }
            {
                let st = self.st();
                // Not an encrypted one: no answer in it could be read.
                let readable = |room: &str| !st.rooms.encrypted.contains(room);
                let last = st.router.last_dm(&peer);
                if let Some(room) = last.filter(|r| st.joined.contains(*r) && readable(r)) {
                    return Ok(room.to_string());
                }
                let mut direct = st.rooms.direct.iter();
                if let Some((room, _)) = direct.find(|(r, p)| **p == peer && readable(r)) {
                    return Ok(room.clone());
                }
            }
            let room = client.dm_room(&peer).await?;
            let mut st = self.st();
            st.rooms.set_direct(&room, &peer);
            st.joined.insert(room.clone());
            return Ok(room);
        }
        let known = self.st().rooms.by_label(chat_id).map(String::from);
        let room = match known {
            Some(room) => room,
            None if chat_id.starts_with('!') => chat_id.to_string(),
            None => client.resolve(&self.cfg.full_alias(chat_id)).await?,
        };
        if !self.st().joined.contains(&room) {
            return Err(Error::Other(format!("you're not in {chat_id}")));
        }
        Ok(room)
    }

    /// Waits until the rooms are known, at the start or after the server was away.
    pub(super) async fn wait_ready(&self) -> Result<(), Error> {
        let mut ready = self.ready.subscribe();
        match tokio::time::timeout(Duration::from_secs(30), ready.wait_for(|r| *r)).await {
            Ok(Ok(_)) => Ok(()),
            _ => Err(Error::Other("not connected to the homeserver".into())),
        }
    }

    /// A post answers whoever was waiting: no "busy" note is due any more,
    /// and the conversation in the room goes on. One in a thread keeps to
    /// the thread, which the account is in from then on.
    fn before_send(&self, room_id: &str, thread: Option<&str>) {
        let mut st = self.st();
        st.ack.answered();
        match thread {
            Some(root) => st.router.join_thread(root),
            None if !st.rooms.direct.contains_key(room_id) => st.router.engage(room_id),
            None => {}
        }
    }

    /// The whole id of a message the session names, which must be in `room`.
    fn named(&self, given: &str, room: &str) -> Result<String, Error> {
        let (id, known_room) = self.st().record.resolve(given).map_err(Error::Other)?;
        if known_room.is_some_and(|r| r != room) {
            return Err(Error::Other(format!(
                "{id} is not in {}",
                self.room_name(room)
            )));
        }
        Ok(id)
    }

    /// The root of the thread `id` is in, or `id` if it is in none: a post
    /// can only start a thread on a message that isn't in one, so naming a
    /// reply in a thread means its thread.
    async fn root_of(&self, room: &str, id: String) -> Result<String, Error> {
        if self.st().router.is_root(&id) {
            return Ok(id);
        }
        let client = self.client()?;
        let event = client.event(room, &id).await.map_err(|e| {
            Error::Other(format!(
                "can't tell whether {id} is in a thread ({e}); pass the thread's first message"
            ))
        })?;
        let root = event
            .get("content")
            .and_then(crate::events::Relation::read)
            .and_then(|r| r.thread().map(String::from));
        Ok(root.unwrap_or(id))
    }

    /// The `m.relates_to` of a post in the thread of `root`: an answer to
    /// `reply_to`, or else to the thread's latest message, as a fallback for
    /// clients that know no threads.
    pub(super) fn in_thread_of(&self, root: &str, reply_to: Option<&str>) -> Value {
        let latest = match reply_to {
            Some(id) => id.to_string(),
            None => self.st().router.latest(root),
        };
        json!({"rel_type": "m.thread", "event_id": root,
               "is_falling_back": reply_to.is_none(),
               "m.in_reply_to": {"event_id": latest}})
    }

    /// The whole thread of `root`: its first message and its newest replies,
    /// `limit` lines in all, oldest first.
    async fn thread_history(&self, room: &str, root: &str, limit: usize) -> Result<String, Error> {
        let client = self.client()?;
        // The newest replies, newest first, and then the first message.
        let mut events = if limit > 1 {
            client.thread(room, root, limit - 1).await?
        } else {
            Vec::new()
        };
        events.push(client.event(room, root).await?);
        events.reverse();
        let chat = self.room_name(room);
        let lines: Vec<String> = events
            .into_iter()
            .filter_map(|v| serde_json::from_value::<crate::events::Event>(v).ok())
            .filter(|e| e.is("m.room.message"))
            .filter_map(|e| {
                let msg = crate::events::Message::read(&e.content, &self.cfg.mark).ok()?;
                let id = e.event_id.as_deref();
                let sender = e.sender.clone().unwrap_or_default();
                let text = super::record::in_thread((id != Some(root)).then_some(root), &msg.body);
                Some(super::record::line(
                    e.origin_server_ts,
                    &chat,
                    id,
                    crate::config::short(&sender),
                    &text,
                ))
            })
            .collect();
        Ok(if lines.is_empty() {
            "(nothing yet)".into()
        } else {
            lines.join("\n")
        })
    }

    /// Where a post goes in `room`, from its `thread` and `reply_to`: the root
    /// of the thread it is in, if any, and its `m.relates_to`.
    async fn placed(
        &self,
        room: &str,
        thread: Option<String>,
        reply_to: Option<String>,
    ) -> Result<(Option<String>, Option<Value>), Error> {
        let thread = match thread.map(|t| self.named(&t, room)).transpose()? {
            Some(id) => Some(self.root_of(room, id).await?),
            None => None,
        };
        let reply_to = reply_to.map(|r| self.named(&r, room)).transpose()?;
        let relates = match (&thread, &reply_to) {
            (Some(root), reply_to) => Some(self.in_thread_of(root, reply_to.as_deref())),
            (None, Some(to)) => Some(json!({"m.in_reply_to": {"event_id": to}})),
            (None, None) => None,
        };
        Ok((thread, relates))
    }

    pub async fn call_tool(&self, name: &str, args: &Value) -> Result<String, Error> {
        let chat_id = || match args.get("chat_id") {
            Some(v) if truthy(v) => text_of(Some(v)),
            _ => self.cfg.default_room.clone(),
        };
        match name {
            "reply" => {
                let thread = maybe_id("thread", args.get("thread"))?;
                let reply_to = maybe_id("reply_to", args.get("reply_to"))?;
                let also = args.get("also_channel").is_some_and(truthy);
                if also && thread.is_none() {
                    return Err(Error::Other(
                        "also_channel is for a post in a thread: give thread too".into(),
                    ));
                }
                self.wait_ready().await?;
                let room = self.target_room(&chat_id()).await?;
                let (thread, relates) = self.placed(&room, thread, reply_to).await?;
                self.before_send(&room, thread.as_deref());
                let text = text_of(args.get("text"));
                let client = self.client()?;
                let id = client
                    .send_text(&self.cfg, &room, &text, &[], relates.as_ref())
                    .await?;
                self.record_mine(&room, &client.me, &text, &id, thread.as_deref());
                if let Some(root) = &thread {
                    self.st().router.in_thread(root, &id);
                }
                let mut place = match &thread {
                    Some(root) => format!(" (thread {})", super::record::short_id(root)),
                    None => String::new(),
                };
                if let (true, Some(root)) = (also, &thread) {
                    let pointer = client
                        .send_pointer(&self.cfg, &room, root, &id, &text)
                        .await;
                    match pointer {
                        Ok((pid, line)) => {
                            // As it was sent: the start of the post and the link.
                            self.record_mine(&room, &client.me, &line, &pid, None);
                            place.push_str(", and pointed to in the room");
                        }
                        Err(e) => {
                            place.push_str(&format!(", but the line in the room failed: {e}"))
                        }
                    }
                }
                Ok(format!("sent to {}{place}", self.room_name(&room)))
            }
            "post_image" => {
                let thread = maybe_id("thread", args.get("thread"))?;
                let reply_to = maybe_id("reply_to", args.get("reply_to"))?;
                self.wait_ready().await?;
                let room = self.target_room(&chat_id()).await?;
                let path = match args.get("path") {
                    Some(p) if !p.is_null() => expand(&text_of(Some(p))),
                    _ => return Err(Error::Other("no path".into())),
                };
                let data = match crate::http::get() {
                    Some(_) => crate::http::shared_file(&self.cfg, &path)?,
                    None => std::fs::read(&path)
                        .map_err(|e| Error::Io(format!("{}: {e}", path.display())))?,
                };
                let (thread, relates) = self.placed(&room, thread, reply_to).await?;
                self.before_send(&room, thread.as_deref());
                let client = self.client()?;
                let id = client
                    .send_image(
                        &room,
                        &path,
                        &data,
                        &text_of(args.get("caption")),
                        relates.as_ref(),
                    )
                    .await?;
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let line = format!("[image {name}]");
                self.record_mine(&room, &client.me, &line, &id, thread.as_deref());
                let place = match &thread {
                    Some(root) => {
                        self.st().router.in_thread(root, &id);
                        format!(" (thread {})", super::record::short_id(root))
                    }
                    None => String::new(),
                };
                Ok(format!("posted {name} to {}{place}", self.room_name(&room)))
            }
            "react" => {
                let id = message_id(args.get("message_id"))?;
                let key = reaction_key(args.get("emoji"))?;
                self.wait_ready().await?;
                let room = self.target_room(&chat_id()).await?;
                let id = self.named(&id, &room)?;
                // An answer to whoever waits, but no post that starts a
                // conversation.
                self.st().ack.answered();
                let client = self.client()?;
                let sent = client.react(&room, &id, &key).await?;
                let (to, quote) = self.st().record.said(&id).unzip();
                let to = to.filter(|t| !t.is_empty());
                let text = crate::format::reacted(
                    &key,
                    to.as_deref().map(crate::config::bare),
                    quote.as_deref(),
                );
                self.record_mine(&room, &client.me, &text, &sent, None);
                Ok(format!("reacted {key} in {}", self.room_name(&room)))
            }
            "room_history" => {
                let limit = history_limit(args.get("limit"))?;
                let want = args
                    .get("chat_id")
                    .filter(|v| truthy(v))
                    .map(|v| text_of(Some(v)));
                if let Some(thread) = maybe_id("thread", args.get("thread"))? {
                    self.wait_ready().await?;
                    let (root, known_room) =
                        self.st().record.resolve(&thread).map_err(Error::Other)?;
                    let room = match (known_room, want) {
                        (Some(room), _) => room,
                        (None, Some(chat)) => self.target_room(&chat).await?,
                        (None, None) => {
                            return Err(Error::Other(format!(
                                "where {root} is isn't known: give its chat_id"
                            )));
                        }
                    };
                    return self.thread_history(&room, &root, limit).await;
                }
                Ok(self.st().record.history(limit, want.as_deref()))
            }
            "rooms" => {
                let st = self.st();
                let mut names: Vec<String> = st.joined.iter().map(|r| st.rooms.name(r)).collect();
                names.sort();
                Ok(if names.is_empty() {
                    "(none)".into()
                } else {
                    names.join("\n")
                })
            }
            other => Err(Error::Other(format!("unknown tool: {other}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn arguments_as_text() {
        assert_eq!(text_of(None), "");
        assert_eq!(text_of(Some(&Value::Null)), "");
        assert_eq!(text_of(Some(&json!("hi"))), "hi");
        assert_eq!(text_of(Some(&json!(5))), "5");
        assert_eq!(text_of(Some(&json!({"a": 1}))), r#"{"a":1}"#);
    }

    #[test]
    fn how_much_history() {
        assert_eq!(history_limit(None).unwrap(), 50);
        assert_eq!(history_limit(Some(&json!(null))).unwrap(), 50);
        assert_eq!(history_limit(Some(&json!(0))).unwrap(), 50);
        assert_eq!(history_limit(Some(&json!(""))).unwrap(), 50);
        assert_eq!(history_limit(Some(&json!(7))).unwrap(), 7);
        assert_eq!(history_limit(Some(&json!(" 7 "))).unwrap(), 7);
        assert_eq!(history_limit(Some(&json!(true))).unwrap(), 1);
        assert_eq!(history_limit(Some(&json!(-3))).unwrap(), 1);
        assert_eq!(history_limit(Some(&json!(1e9))).unwrap(), HISTORY);
        assert!(history_limit(Some(&json!("x"))).is_err());
        assert!(history_limit(Some(&json!([1]))).is_err());
    }

    #[test]
    fn what_a_reaction_is_sent_with() {
        assert_eq!(message_id(Some(&json!(" $abc "))).unwrap(), "$abc");
        assert_eq!(
            message_id(Some(&json!("$a:s.example"))).unwrap(),
            "$a:s.example"
        );
        for wrong in [
            json!(null),
            json!(""),
            json!("$"),
            json!("abc"),
            json!("$a b"),
            json!("$a\nb"),
            json!(format!("${}", "a".repeat(300))),
            json!(5),
        ] {
            assert!(message_id(Some(&wrong)).is_err(), "{wrong}");
        }
        assert!(message_id(None).is_err());
        assert_eq!(reaction_key(Some(&json!(" 👍 "))).unwrap(), "👍");
        assert_eq!(reaction_key(Some(&json!("👨‍👩‍👧‍👦"))).unwrap(), "👨‍👩‍👧‍👦");
        for wrong in [
            json!(null),
            json!(""),
            json!("  "),
            json!("a\nb"),
            json!("x".repeat(MAX_KEY + 1)),
        ] {
            assert!(reaction_key(Some(&wrong)).is_err(), "{wrong}");
        }
    }

    #[tokio::test]
    async fn the_tools_without_a_homeserver() {
        let b = Bridge::new(super::super::router::tests::config(&[]), false);
        assert_eq!(b.call_tool("rooms", &json!({})).await.unwrap(), "(none)");
        assert_eq!(
            b.call_tool("room_history", &json!({})).await.unwrap(),
            "(nothing yet)"
        );
        assert_eq!(
            b.call_tool("nonsense", &json!({}))
                .await
                .unwrap_err()
                .to_string(),
            "unknown tool: nonsense"
        );
    }
}
