//! The session's tools: `reply`, `post_image`, `react`, `room_history` and `rooms`.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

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
    let id = text_of(value).trim().to_string();
    if !id.starts_with('$')
        || id.len() < 2
        || id.len() > crate::events::MAX_EVENT_ID
        || id.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(Error::Other(
            "message_id is not the id of a message (an event's message_id, \
             or the $… a line shows)"
                .into(),
        ));
    }
    Ok(id)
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
    fn client(&self) -> Result<Arc<Client>, Error> {
        self.st()
            .client
            .clone()
            .ok_or_else(|| Error::Other("not connected to the homeserver".into()))
    }

    /// chat_id ("#room", a name, a room id) -> the room to post to.
    async fn target_room(&self, chat_id: &str) -> Result<String, Error> {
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
                if let Some(room) = st.router.last_dm(&peer).filter(|r| st.joined.contains(*r)) {
                    return Ok(room.to_string());
                }
                if let Some((room, _)) = st.rooms.direct.iter().find(|(_, p)| **p == peer) {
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
    async fn wait_ready(&self) -> Result<(), Error> {
        let mut ready = self.ready.subscribe();
        match tokio::time::timeout(Duration::from_secs(30), ready.wait_for(|r| *r)).await {
            Ok(Ok(_)) => Ok(()),
            _ => Err(Error::Other("not connected to the homeserver".into())),
        }
    }

    /// A post answers whoever was waiting: no "busy" note is due any more,
    /// and the conversation in the room goes on.
    fn before_send(&self, room_id: &str) {
        let mut st = self.st();
        st.ack.answered();
        if !st.rooms.direct.contains_key(room_id) {
            st.router.engage(room_id);
        }
    }

    pub async fn call_tool(&self, name: &str, args: &Value) -> Result<String, Error> {
        let chat_id = || match args.get("chat_id") {
            Some(v) if truthy(v) => text_of(Some(v)),
            _ => self.cfg.default_room.clone(),
        };
        match name {
            "reply" => {
                self.wait_ready().await?;
                let room = self.target_room(&chat_id()).await?;
                self.before_send(&room);
                let text = text_of(args.get("text"));
                let client = self.client()?;
                let id = client.send_text(&self.cfg, &room, &text, &[]).await?;
                self.record_mine(&room, &client.me, &text, &id);
                Ok(format!("sent to {}", self.room_name(&room)))
            }
            "post_image" => {
                self.wait_ready().await?;
                let room = self.target_room(&chat_id()).await?;
                let path = match args.get("path") {
                    Some(p) if !p.is_null() => expand(&text_of(Some(p))),
                    _ => return Err(Error::Other("no path".into())),
                };
                self.before_send(&room);
                let client = self.client()?;
                let id = client
                    .send_image(&room, &path, &text_of(args.get("caption")))
                    .await?;
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                self.record_mine(&room, &client.me, &format!("[image {name}]"), &id);
                Ok(format!("posted {name} to {}", self.room_name(&room)))
            }
            "react" => {
                let id = message_id(args.get("message_id"))?;
                let key = reaction_key(args.get("emoji"))?;
                self.wait_ready().await?;
                let room = self.target_room(&chat_id()).await?;
                let (id, known_room) = self.st().record.resolve(&id).map_err(Error::Other)?;
                if known_room.is_some_and(|r| r != room) {
                    return Err(Error::Other(format!(
                        "{id} is not in {}",
                        self.room_name(&room)
                    )));
                }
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
                self.record_mine(&room, &client.me, &text, &sent);
                Ok(format!("reacted {key} in {}", self.room_name(&room)))
            }
            "room_history" => {
                let limit = history_limit(args.get("limit"))?;
                let want = args
                    .get("chat_id")
                    .filter(|v| truthy(v))
                    .map(|v| text_of(Some(v)));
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
