//! What each joined room is called and whether it's a direct chat.

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;
use serde_json::Value;

use crate::config::short;
use crate::events::{Event, Raw, State};

#[derive(Default)]
pub struct Rooms {
    /// room id -> "#room", "@name" or "#" and the room's name
    label: IndexMap<String, String>,
    /// room id -> the peer's user id
    pub direct: IndexMap<String, String>,
    /// Rooms that are encrypted, of which the bridge can read nothing.
    pub encrypted: HashSet<String>,
    /// room id -> the accounts joined to it, as its member state says. A room
    /// that has no entry is one whose members aren't known.
    members: HashMap<String, HashSet<String>>,
}

impl Rooms {
    /// Reads a room's state events, for `me`. One that isn't made as it
    /// should be says nothing.
    pub fn learn<'a>(&mut self, me: &str, room_id: &str, events: impl Iterator<Item = &'a Raw>) {
        for event in events.filter_map(|e| Event::read(e).ok()) {
            match event.state() {
                Some(State::Alias(alias)) => {
                    self.label
                        .insert(room_id.to_string(), short(&alias).to_string());
                }
                Some(State::Name(name)) if !self.label.contains_key(room_id) => {
                    self.label.insert(room_id.to_string(), format!("#{name}"));
                }
                Some(State::Member(member)) => {
                    match member.membership.as_deref() {
                        Some("join") => {
                            self.members
                                .entry(room_id.to_string())
                                .or_default()
                                .insert(member.user.clone());
                        }
                        // Left, banned, invited but not yet joined: not in the
                        // room. A room first seen by such an event is known to
                        // have at least that account out of it.
                        Some(_) => {
                            self.members
                                .entry(room_id.to_string())
                                .or_default()
                                .remove(&member.user);
                        }
                        None => {}
                    }
                    if member.direct
                        && member.user == me
                        && let Some(sender) = event.sender.filter(|s| s != me)
                    {
                        self.direct.insert(room_id.to_string(), sender);
                    }
                }
                Some(State::Encrypted) => {
                    self.encrypted.insert(room_id.to_string());
                }
                _ => {}
            }
        }
        if let Some(peer) = self.direct.get(room_id) {
            self.label
                .insert(room_id.to_string(), short(peer).to_string());
        }
    }

    /// Reads the account's `m.direct`: its direct chats by peer.
    pub fn learn_account_data(&mut self, events: &[Raw]) {
        for event in events.iter().filter_map(|e| Event::read(e).ok()) {
            if !event.is("m.direct") {
                continue;
            }
            for (peer, ids) in event.content.as_object().into_iter().flatten() {
                for room_id in ids
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    self.set_direct(room_id, peer);
                }
            }
        }
    }

    /// The accounts joined to a room, if its members are known (its state has
    /// been read); `None` when they aren't, so a caller keeps rather than drops.
    pub fn members_of(&self, room_id: &str) -> Option<&HashSet<String>> {
        self.members.get(room_id)
    }

    pub fn set_direct(&mut self, room_id: &str, peer: &str) {
        self.direct.insert(room_id.to_string(), peer.to_string());
        self.label
            .insert(room_id.to_string(), short(peer).to_string());
    }

    pub fn name(&self, room_id: &str) -> String {
        self.label
            .get(room_id)
            .cloned()
            .unwrap_or_else(|| room_id.to_string())
    }

    /// The room that is called this, whatever the case of its letters.
    pub fn by_label(&self, chat_id: &str) -> Option<&str> {
        let wanted = chat_id.to_lowercase();
        self.label
            .iter()
            .find(|(_, label)| label.to_lowercase() == wanted)
            .map(|(room_id, _)| room_id.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn raw(value: Value) -> Raw {
        serde_json::value::to_raw_value(&value).unwrap()
    }

    #[test]
    fn names() {
        let mut rooms = Rooms::default();
        let events = [
            raw(json!({"type": "m.room.name", "content": {"name": "a room"}})),
            raw(json!(5)),
            raw(json!({"type": "m.room.canonical_alias", "content": {"alias": 5}})),
            raw(json!({"type": "m.room.canonical_alias", "content": {"alias": "#Room:server"}})),
            raw(json!({"type": "m.room.name", "content": {"name": "another name"}})),
        ];
        rooms.learn("@me:server", "!a", events.iter());
        assert_eq!(rooms.name("!a"), "#Room");
        assert_eq!(rooms.by_label("#room"), Some("!a"));
        assert_eq!(rooms.name("!b"), "!b");
    }

    #[test]
    fn members_from_the_state() {
        let member = |who: &str, membership: &str| {
            raw(
                json!({"type": "m.room.member", "state_key": who, "sender": who,
                       "content": {"membership": membership}}),
            )
        };
        // A room with no member event: its members aren't known.
        let mut rooms = Rooms::default();
        rooms.learn(
            "@me:s",
            "!q",
            [raw(
                json!({"type": "m.room.name", "content": {"name": "q"}}),
            )]
            .iter(),
        );
        assert_eq!(rooms.members_of("!q"), None);
        // Joined is in; left and banned are out again; invited isn't in yet.
        let events = [
            member("@ann:s", "join"),
            member("@bob:s", "join"),
            member("@bob:s", "leave"),
            member("@cat:s", "join"),
            member("@cat:s", "ban"),
            member("@dan:s", "invite"),
        ];
        rooms.learn("@me:s", "!a", events.iter());
        let members = rooms.members_of("!a").expect("members are known");
        assert!(members.contains("@ann:s"), "{members:?}");
        assert!(!members.contains("@bob:s"), "{members:?}");
        assert!(!members.contains("@cat:s"), "{members:?}");
        assert!(!members.contains("@dan:s"), "{members:?}");
        assert_eq!(members.len(), 1);
    }

    #[test]
    fn encrypted() {
        // By its state, or by a message that is encrypted.
        for kind in ["m.room.encryption", "m.room.encrypted"] {
            let mut rooms = Rooms::default();
            let events = [raw(json!({"type": kind, "content": {"algorithm": "x"}}))];
            rooms.learn("@me:server", "!a", events.iter());
            rooms.learn(
                "@me:server",
                "!b",
                [raw(json!({"type": "m.room.name"}))].iter(),
            );
            assert!(rooms.encrypted.contains("!a") && rooms.encrypted.len() == 1);
        }
    }

    #[test]
    fn direct_chats() {
        let mut rooms = Rooms::default();
        let invite = [raw(
            json!({"type": "m.room.member", "state_key": "@me:server", "sender": "@peer:server",
                             "content": {"membership": "invite", "is_direct": true}}),
        )];
        rooms.learn("@me:server", "!a", invite.iter());
        assert_eq!(rooms.name("!a"), "@peer");
        rooms.learn_account_data(&[raw(
            json!({"type": "m.direct", "content": {"@other:server": ["!b", 5]}}),
        )]);
        assert_eq!(
            rooms.direct.get("!b").map(String::as_str),
            Some("@other:server")
        );
    }
}
