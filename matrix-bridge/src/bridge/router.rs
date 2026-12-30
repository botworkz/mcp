//! Who is heard, and how: what becomes of a message of somebody else, by
//! where it was said, who said it and whom it addresses.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::config::{Config, bare};
use crate::events::{Mentions, Message};
use crate::format;

/// How many threads are remembered: the newest so many seen.
pub const THREADS: usize = 1000;

/// What a message is in, or answers, as far as it concerns the account.
#[derive(Debug, Default, Clone, Copy)]
pub struct Related<'a> {
    /// The thread it is in.
    pub thread: Option<&'a str>,
    /// The thread's first message is the account's own.
    pub root_mine: bool,
    /// What it answers is the account's own.
    pub reply_mine: bool,
}

/// A message of somebody else's that is being routed: where it is, who sent
/// it, whether the room is a direct chat, and what it says.
#[derive(Clone, Copy)]
pub struct Incoming<'a> {
    pub room_id: &'a str,
    pub sender: &'a str,
    pub direct: bool,
    pub msg: &'a Message,
}

/// A thread: whether the account is in it, and its latest message.
struct Thread {
    joined: bool,
    latest: String,
}

/// What becomes of a message.
#[derive(Debug, PartialEq, Clone)]
pub enum Route {
    /// It is pushed into the session, as this kind of event.
    Push {
        kind: &'static str,
        wants_reply: bool,
    },
    /// It is kept for the next digest.
    Digest,
    /// It is kept only in the history: not pushed, and not in the digest.
    Drop,
}

/// The conversations the account is in, what each bot has been allowed of
/// late, and where each person last wrote to it directly.
pub struct Router {
    cfg: Arc<Config>,
    engaged_until: HashMap<String, Instant>,
    bot_mentions: HashMap<String, VecDeque<Instant>>,
    /// peer -> the direct room they last wrote in
    last_dm: HashMap<String, String>,
    /// root -> the thread, of the newest so many seen.
    threads: HashMap<String, Thread>,
    /// Their roots, the oldest first.
    thread_order: VecDeque<String>,
}

impl Router {
    pub fn new(cfg: Arc<Config>) -> Router {
        Router {
            cfg,
            engaged_until: HashMap::new(),
            bot_mentions: HashMap::new(),
            last_dm: HashMap::new(),
            threads: HashMap::new(),
            thread_order: VecDeque::new(),
        }
    }

    fn thread_mut(&mut self, root: &str) -> &mut Thread {
        if !self.threads.contains_key(root) {
            self.thread_order.push_back(root.to_string());
            if self.thread_order.len() > THREADS
                && let Some(old) = self.thread_order.pop_front()
            {
                self.threads.remove(&old);
            }
        }
        self.threads.entry(root.to_string()).or_insert(Thread {
            joined: false,
            latest: root.to_string(),
        })
    }

    /// The message `id` is the latest in the thread of `root`.
    pub fn in_thread(&mut self, root: &str, id: &str) {
        self.thread_mut(root).latest = id.to_string();
    }

    /// The account is in the thread of `root` from now: what is said in it
    /// is pushed to it.
    pub fn join_thread(&mut self, root: &str) {
        self.thread_mut(root).joined = true;
    }

    /// Whether `id` is known as the root of a thread.
    pub fn is_root(&self, id: &str) -> bool {
        self.threads.contains_key(id)
    }

    /// Whether the account is in the thread of `root`.
    pub fn joined(&self, root: &str) -> bool {
        self.threads.get(root).is_some_and(|t| t.joined)
    }

    /// The latest message the bridge has seen in the thread of `root`, or
    /// the root.
    pub fn latest(&self, root: &str) -> String {
        self.threads
            .get(root)
            .map_or_else(|| root.to_string(), |t| t.latest.clone())
    }

    /// Addressed by name, not just an @room/@here broadcast. An explicit
    /// @name: a bare name in passing is heard but not treated as a question
    /// waiting on an answer.
    fn named_me(&self, me: &str, msg: &Message, mentions: &Mentions) -> bool {
        mentions.user_ids.iter().any(|u| u == me) || format::names(&msg.body, &self.cfg.nick, false)
    }

    /// Whether a notice names an account other than this one that is in the
    /// room. A word with an `@` isn't always a name (a title's "@sha256"), so
    /// a name counts only if it resolves to a member; with no member list
    /// (`None`) nothing counts, and the caller keeps the notice.
    fn names_member(
        &self,
        msg: &Message,
        mentions: &Mentions,
        members: Option<&HashSet<String>>,
    ) -> bool {
        let Some(members) = members else {
            return false;
        };
        mentions.user_ids.iter().any(|u| members.contains(u))
            || format::at_names(&msg.body)
                .iter()
                .any(|name| members.contains(&self.cfg.user_id(name)))
    }

    /// From a human a bare name counts; from a bot only @name does, so a
    /// bot's report that has the name as a word in it doesn't summon anyone.
    fn mentions_me(&self, me: &str, msg: &Message, mentions: &Mentions, human: bool) -> bool {
        mentions.user_ids.iter().any(|u| u == me)
            || mentions.room
            || format::names(&msg.body, &self.cfg.nick, human)
            || format::broadcast(&msg.body)
    }

    /// Whether a message of a bot is pushed, which uses up one of the pushes
    /// that bot is allowed in a while. Each bot has its own count, which
    /// nobody else's messages touch.
    fn bot_allowed(&mut self, sender: &str) -> bool {
        let window = Duration::from_secs(self.cfg.bot_window);
        let seen = self.bot_mentions.entry(sender.to_string()).or_default();
        let now = Instant::now();
        while seen
            .front()
            .is_some_and(|t| now.duration_since(*t) > window)
        {
            seen.pop_front();
        }
        if seen.len() >= self.cfg.bot_mentions {
            return false;
        }
        seen.push_back(now);
        true
    }

    /// What becomes of a message of somebody else.
    ///
    /// A human's is always pushed if it is direct, addresses the account, or
    /// is part of a conversation; so is a bot's (any other account's), as long
    /// as that bot has pushes left; what it sends beyond those is kept for the digest.
    /// With a role that names its bots, those are pushed without a limit, and
    /// what any other bot addresses to the account goes to the digest. What
    /// addresses nobody goes to the digest.
    #[cfg(test)]
    pub fn route(
        &mut self,
        me: &str,
        room_id: &str,
        sender: &str,
        direct: bool,
        msg: &Message,
    ) -> Route {
        self.route_related(
            me,
            Incoming {
                room_id,
                sender,
                direct,
                msg,
            },
            Related::default(),
            None,
        )
    }

    /// As `route_related`, with no member list (so a notice that names someone
    /// is kept, not dropped): what most tests want.
    #[cfg(test)]
    fn route_rel(
        &mut self,
        me: &str,
        room_id: &str,
        sender: &str,
        direct: bool,
        msg: &Message,
        related: Related,
    ) -> Route {
        self.route_related(
            me,
            Incoming {
                room_id,
                sender,
                direct,
                msg,
            },
            related,
            None,
        )
    }

    /// What becomes of a message of somebody else that may be in a thread,
    /// or answer one of the account's own.
    ///
    /// A thread is a conversation of those in it: whoever started it, wrote
    /// in it, or was named in it (from then on). In one the account is in, a
    /// message is pushed as kind "thread" when it answers one of the account's
    /// own or is the user's own line; one that names the account is a
    /// "mention", as anywhere. Anything else, as what is said in a thread it
    /// isn't in, is for the digest, even where a conversation is going on in
    /// the room. Nothing said in a thread starts or keeps up a conversation in
    /// the room. A
    /// reply to one of the account's own messages outside a thread is pushed
    /// as kind "reply", and is part of a conversation as a mention is.
    pub fn route_related(
        &mut self,
        me: &str,
        incoming: Incoming,
        related: Related,
        members: Option<&HashSet<String>>,
    ) -> Route {
        let Incoming {
            room_id,
            sender,
            direct,
            msg,
        } = incoming;
        let human = self.cfg.is_human(sender);
        // A bridge's automatic line, such as "busy", is for the room and the
        // history, never a push and not the digest either: it is another
        // session's own note, no news here. Nor does it join a thread or start
        // a conversation. Only a bridge's account makes one, by the marker, not
        // the text; from a human's, the marker is no reason to keep a message
        // from the session.
        if msg.auto.is_some() && !human {
            return Route::Drop;
        }
        // A bridge's pointer to a message of a thread the account is in goes the
        // same way: the account had the message itself. Only a bridge makes one.
        if !human && msg.pointer.as_deref().is_some_and(|root| self.joined(root)) {
            return Route::Drop;
        }
        // A notifier account (a forge's bot): heard only when it names the
        // account with an `@`. A notice it addresses to someone else who is in
        // the room is theirs, not news for this session, so it leaves the
        // digest too; a notice that names nobody of the room (news, a broadcast,
        // or a word with an `@` that is no account here) is what the digest
        // keeps. It starts no conversation and joins no thread, whatever a
        // conversation, a thread it is in, or an allowance would otherwise make
        // of it.
        if !human && self.cfg.is_announce(sender) {
            let mentions = msg.mentions();
            return if self.named_me(me, msg, &mentions) {
                Route::Push {
                    kind: "mention",
                    wants_reply: false,
                }
            } else if self.names_member(msg, &mentions, members) {
                Route::Drop
            } else {
                Route::Digest
            };
        }
        if let Some(root) = related.thread {
            let mentions = msg.mentions();
            let named = self.named_me(me, msg, &mentions);
            if named || related.root_mine {
                self.join_thread(root);
            }
            let (kind, wants_reply) = if direct {
                self.last_dm.insert(sender.to_string(), room_id.to_string());
                ("direct", human)
            } else if self.mentions_me(me, msg, &mentions, human) {
                ("mention", human && named)
            } else if related.reply_mine {
                // A reply to one of the account's own messages is heard, and
                // the "busy" note is due as for any answer.
                ("thread", human)
            } else if self.joined(root) && self.cfg.is_user(sender) {
                // The user's own line reaches the session in a thread it is
                // in; it addresses no answer, so no "busy" note. In a thread
                // it isn't in, even the user's line waits for the digest.
                ("thread", false)
            } else {
                // Being in the thread does not by itself wake the session: a
                // line that neither names the account, answers one of its own,
                // nor is the user's is for the digest.
                return Route::Digest;
            };
            if !human && !self.bot_heard(sender, false) {
                return Route::Digest;
            }
            return Route::Push { kind, wants_reply };
        }
        let (kind, wants_reply) = if direct {
            self.last_dm.insert(sender.to_string(), room_id.to_string());
            ("direct", human)
        } else {
            let mentions = msg.mentions();
            if self.mentions_me(me, msg, &mentions, human) {
                // The "busy" note is not for broadcasts or bots.
                ("mention", human && self.named_me(me, msg, &mentions))
            } else if related.reply_mine {
                ("reply", human)
            } else if self.engaged(room_id) {
                ("conversation", false)
            } else {
                return Route::Digest;
            }
        };
        if !human && !self.bot_heard(sender, kind == "conversation") {
            return Route::Digest;
        }
        // Being addressed starts a conversation, and a human keeps one going.
        if kind == "mention" || kind == "reply" || (kind == "conversation" && human) {
            self.engage(room_id);
        }
        Route::Push { kind, wants_reply }
    }

    /// Whether what an account that is no human's addresses to the account
    /// is pushed: if the role names it, or if the role names no bots and it
    /// has pushes left. Over its allowance it is kept for the digest; nothing
    /// is lost. What only passes by (`chatter`: a line of a conversation, a
    /// reaction) has an allowance of its own, so that it can't use up the one
    /// for what addresses the account.
    fn bot_heard(&mut self, sender: &str, chatter: bool) -> bool {
        let cfg = self.cfg.clone();
        match &cfg.bots {
            Some(bots) => bots.iter().any(|b| b == bare(sender)),
            None if chatter => self.bot_allowed(&format!("{sender} chatter")),
            None => self.bot_allowed(sender),
        }
    }

    /// What becomes of a reaction of somebody else, `mine` if it is to one
    /// of the account's own messages.
    ///
    /// It is heard as a message is that addresses the account if it is to
    /// one of its own, or is in a direct chat, and as a line of a conversation if one is going on in the
    /// room. Whose it is counts as for a message. It waits on no answer, and
    /// neither starts a conversation nor keeps one going. Anything else goes
    /// to the digest.
    pub fn route_reaction(
        &mut self,
        room_id: &str,
        sender: &str,
        direct: bool,
        mine: bool,
    ) -> Route {
        if !(direct || mine || self.engaged(room_id)) {
            return Route::Digest;
        }
        // A notifier account's reaction names nobody, so it is never a notice
        // to the account: for the digest.
        if !self.cfg.is_human(sender) && self.cfg.is_announce(sender) {
            return Route::Digest;
        }
        if !self.cfg.is_human(sender) && !self.bot_heard(sender, true) {
            return Route::Digest;
        }
        Route::Push {
            kind: "reaction",
            wants_reply: false,
        }
    }

    /// A conversation in the room starts, or goes on, from now.
    pub fn engage(&mut self, room_id: &str) {
        // The setting is at most MAX_SECONDS; and should a clock not hold the
        // sum all the same, the conversation is as long as it can hold.
        let now = Instant::now();
        let until = now
            .checked_add(Duration::from_secs(self.cfg.engaged.max(0) as u64))
            .unwrap_or(now + Duration::from_secs(86400));
        self.engaged_until.insert(room_id.to_string(), until);
    }

    /// Whether the account is in a conversation in the room.
    pub fn engaged(&self, room_id: &str) -> bool {
        self.engaged_until
            .get(room_id)
            .is_some_and(|until| Instant::now() < *until)
    }

    /// The direct room a person last wrote to the account in.
    pub fn last_dm(&self, peer: &str) -> Option<&str> {
        self.last_dm.get(peer).map(String::as_str)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use serde_json::json;

    /// A config of a homeserver "s", with the human ann and an account "me".
    pub fn config(env: &[(&str, &str)]) -> Arc<Config> {
        let text = r#"
            homeserver.server_name = "s"
            people.humans = ["ann"]
            bridge.bot_mentions = 2
            roles.keeper.bots = ["bot"]
            roles.keeper.announce = ["crier"]
        "#;
        let env = |name: &str| match name {
            "MATRIX_BRIDGE_NICK" => Some("me".to_string()),
            name => env
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| v.to_string()),
        };
        Arc::new(Config::from(text, &env).unwrap())
    }

    fn router(env: &[(&str, &str)]) -> Router {
        Router::new(config(env))
    }

    fn said(body: &str) -> Message {
        Message::read(&json!({"msgtype": "m.text", "body": body}), "test").unwrap()
    }

    const ME: &str = "@me:s";

    fn push(kind: &'static str, wants_reply: bool) -> Route {
        Route::Push { kind, wants_reply }
    }

    #[test]
    fn a_conversation_of_any_length() {
        for engaged in [i64::MAX, crate::config::MAX_SECONDS, 0, -1, i64::MIN] {
            let mut r = router(&[("MATRIX_BRIDGE_ENGAGED", &engaged.to_string())]);
            r.engage("!a");
            assert_eq!(r.engaged("!a"), engaged > 0, "{engaged}");
        }
    }

    #[test]
    fn where_each_last_wrote_directly() {
        let mut r = router(&[]);
        assert_eq!(r.last_dm("@ann:s"), None);
        r.route(ME, "!dm1", "@ann:s", true, &said("hi"));
        r.route(ME, "!dm2", "@ann:s", true, &said("hi"));
        r.route(ME, "!a", "@ann:s", false, &said("@me hi"));
        assert_eq!(r.last_dm("@ann:s"), Some("!dm2"));
        // A direct message is no conversation in a room.
        assert!(!r.engaged("!dm2") && r.engaged("!a"));
    }

    #[test]
    fn humans_are_always_heard() {
        let mut b = router(&[]);
        for _ in 0..10 {
            assert_eq!(
                b.route(ME, "!dm", "@ann:s", true, &said("hi")),
                push("direct", true)
            );
            assert_eq!(
                b.route(ME, "!a", "@ann:s", false, &said("me: hi")),
                push("mention", false)
            );
            assert_eq!(
                b.route(ME, "!a", "@ann:s", false, &said("@me hi")),
                push("mention", true)
            );
            assert_eq!(
                b.route(ME, "!a", "@ann:s", false, &said("and so on")),
                push("conversation", false)
            );
        }
        assert_eq!(
            b.route(ME, "!b", "@ann:s", false, &said("to nobody")),
            Route::Digest
        );
        assert_eq!(
            b.route(ME, "!b", "@ann:s", false, &said("@room hi")),
            push("mention", false)
        );
    }

    #[test]
    fn a_pointer_to_a_thread_it_is_in_is_dropped() {
        let pointer = |root: &str| {
            Message::read(
                &json!({
                    "msgtype": "m.text", "body": "@me ↳ in a thread: done",
                    "m.mentions": {"user_ids": [ME]},
                    "test.thread": {"root": root, "event": "$e"},
                }),
                "test",
            )
            .unwrap()
        };
        let mut r = router(&[]);
        r.join_thread("$in");
        assert_eq!(
            r.route(ME, "!a", "@bot:s", false, &pointer("$in")),
            Route::Drop
        );
        // One it isn't in is routed as any line of the room.
        assert_eq!(
            r.route(ME, "!a", "@bot:s", false, &pointer("$out")),
            push("mention", false)
        );
        // From a human's account the marker counts for nothing.
        assert_eq!(
            r.route(ME, "!a", "@ann:s", false, &pointer("$in")),
            push("mention", true)
        );
    }

    #[test]
    fn a_bridges_automatic_line_is_never_pushed() {
        let auto = |body: &str| {
            Message::read(
                &json!({
                    "msgtype": "m.notice", "body": body, "m.mentions": {"user_ids": [ME]},
                    "test.auto": "busy",
                }),
                "test",
            )
            .unwrap()
        };
        // From a bridge (a bot's account): not when it names the account,
        // comes directly, is in a conversation, or is in a thread the account
        // is in; and it starts no conversation and joins no thread.
        let mut r = router(&[]);
        assert_eq!(
            r.route(ME, "!a", "@bot:s", false, &auto("@me busy")),
            Route::Drop
        );
        assert_eq!(
            r.route(ME, "!dm", "@bot:s", true, &auto("busy")),
            Route::Drop
        );
        r.engage("!b");
        assert_eq!(
            r.route(ME, "!b", "@bot:s", false, &auto("busy")),
            Route::Drop
        );
        let thread = related(Some("$t"), true, false);
        assert_eq!(
            r.route_rel(ME, "!b", "@bot:s", false, &auto("@me busy"), thread),
            Route::Drop
        );
        assert!(!r.engaged("!a"));
        // A bot a role names, otherwise pushed without a limit, is no exception;
        // without the marker the same is pushed.
        let mut named = router(&[
            ("MATRIX_BRIDGE_ROLE", "keeper"),
            ("MATRIX_BRIDGE_BOTS", "pal"),
        ]);
        assert_eq!(
            named.route(ME, "!a", "@pal:s", false, &auto("@me busy")),
            Route::Drop
        );
        assert_eq!(
            named.route(ME, "!a", "@pal:s", false, &said("@me busy")),
            push("mention", false)
        );
        // From a human's account the marker counts for nothing.
        let mut h = router(&[]);
        assert_eq!(
            h.route(ME, "!a", "@ann:s", false, &auto("@me busy")),
            push("mention", true)
        );
        assert_eq!(
            h.route(ME, "!dm", "@ann:s", true, &auto("busy")),
            push("direct", true)
        );
    }

    #[test]
    fn a_bot_is_heard_a_few_times_and_then_in_the_digest() {
        let mut b = router(&[]);
        // Direct messages: beyond its pushes they are kept for the digest.
        assert_eq!(
            b.route(ME, "!dm", "@bot:s", true, &said("1")),
            push("direct", false)
        );
        assert_eq!(
            b.route(ME, "!dm", "@bot:s", true, &said("2")),
            push("direct", false)
        );
        assert_eq!(
            b.route(ME, "!dm", "@bot:s", true, &said("3")),
            Route::Digest
        );
        // So is what else it addresses to the account.
        assert_eq!(
            b.route(ME, "!a", "@bot:s", false, &said("@me 4")),
            Route::Digest
        );
        assert!(
            !b.engaged("!a"),
            "what is kept for the digest starts no conversation"
        );
        // What it addresses to nobody is for the digest, as anybody's.
        assert_eq!(
            b.route(ME, "!a", "@bot:s", false, &said("me is only named")),
            Route::Digest
        );
        // Each bot has its own count, and a human's messages are in none.
        assert_eq!(
            b.route(ME, "!a", "@other:s", false, &said("@me 1")),
            push("mention", false)
        );
        assert_eq!(
            b.route(ME, "!a", "@other:s", false, &said("part of it, 2")),
            push("conversation", false)
        );
        assert_eq!(
            b.route(ME, "!a", "@other:s", false, &said("part of it, 3")),
            push("conversation", false)
        );
        assert_eq!(
            b.route(ME, "!a", "@other:s", false, &said("part of it, 4")),
            Route::Digest
        );
        // What passed by has used up nothing of what addresses the account.
        assert_eq!(
            b.route(ME, "!a", "@other:s", false, &said("@me 5")),
            push("mention", false)
        );
        assert_eq!(
            b.route(ME, "!a", "@bot:s", false, &said("part of it")),
            push("conversation", false)
        );
        assert_eq!(
            b.route(ME, "!dm2", "@ann:s", true, &said("hi")),
            push("direct", true)
        );
        assert_eq!(
            b.route(ME, "!a", "@ann:s", false, &said("part of it")),
            push("conversation", false)
        );
    }

    #[test]
    fn a_role_names_the_bots_it_hears() {
        let mut b = router(&[("MATRIX_BRIDGE_ROLE", "keeper")]);
        for _ in 0..10 {
            assert_eq!(
                b.route(ME, "!a", "@bot:s", false, &said("@me hi")),
                push("mention", false)
            );
        }
        assert_eq!(
            b.route(ME, "!a", "@other:s", false, &said("@me hi")),
            Route::Digest
        );
        assert_eq!(
            b.route(ME, "!dm", "@other:s", true, &said("hi")),
            Route::Digest
        );
        let mut b = router(&[
            ("MATRIX_BRIDGE_ROLE", "keeper"),
            ("MATRIX_BRIDGE_BOTS", "other"),
        ]);
        assert_eq!(
            b.route(ME, "!a", "@bot:s", false, &said("@me hi")),
            Route::Digest
        );
        assert_eq!(
            b.route(ME, "!a", "@other:s", false, &said("@me hi")),
            push("mention", false)
        );
    }

    #[test]
    fn an_event_that_says_wrongly_whom_it_mentions() {
        // It is read for its text: a human's message is not lost over it.
        let mut b = router(&[]);
        for wrong in [
            json!(5),
            json!(null),
            json!({"user_ids": ME}),
            json!({"user_ids": 5}),
        ] {
            let named =
                Message::read(&json!({"body": "me: hi", "m.mentions": wrong}), "test").unwrap();
            assert_eq!(
                b.route(ME, "!a", "@ann:s", false, &named),
                push("mention", false),
                "{wrong}"
            );
            let unnamed =
                Message::read(&json!({"body": "hi", "m.mentions": wrong}), "test").unwrap();
            assert_eq!(
                b.route(ME, "!b", "@ann:s", false, &unnamed),
                Route::Digest,
                "{wrong}"
            );
            assert_eq!(
                b.route(ME, "!dm", "@ann:s", true, &unnamed),
                push("direct", true)
            );
        }
    }

    /// Humans and the accounts that are none (another agent's, a service's),
    /// under and over the allowance (two here).
    #[test]
    fn the_three_kinds_of_account() {
        let mut b = router(&[]);
        for (sender, human, over) in [
            ("@ann:s", true, None),
            ("@agent:s", false, Some(Route::Digest)),
            ("@bot:s", false, Some(Route::Digest)),
        ] {
            let room = format!("!room-{sender}");
            let dm = format!("!dm-{sender}");
            // Under it, all three are pushed.
            assert_eq!(
                b.route(ME, &room, sender, false, &said("@me 1")),
                push("mention", human)
            );
            assert_eq!(
                b.route(ME, &dm, sender, true, &said("2")),
                push("direct", human)
            );
            // And as many of what only passes by.
            for _ in 0..2 {
                assert_eq!(
                    b.route(ME, &room, sender, false, &said("2")),
                    push("conversation", false)
                );
            }
            // Over it, a human still is; another account's goes to the digest:
            // what it addresses to the account, says to it directly, or adds to a conversation.
            for n in 0..3 {
                let wanted = |kind, wants_reply| over.clone().unwrap_or(push(kind, wants_reply));
                assert_eq!(
                    b.route(ME, &room, sender, false, &said("@me 3")),
                    wanted("mention", human),
                    "{sender} {n}"
                );
                assert_eq!(
                    b.route(ME, &dm, sender, true, &said("4")),
                    wanted("direct", human),
                    "{sender} {n}"
                );
                assert_eq!(
                    b.route(ME, &room, sender, false, &said("5")),
                    wanted("conversation", false),
                    "{sender} {n}"
                );
            }
        }
        // One account's count is not another's.
        assert_eq!(
            b.route(ME, "!a", "@agent2:s", false, &said("@me")),
            push("mention", false)
        );
        // What addresses nobody, where no conversation is, is for the digest from all.
        for sender in ["@ann:s", "@agent:s", "@bot:s"] {
            assert_eq!(
                b.route(ME, "!quiet", sender, false, &said("to nobody")),
                Route::Digest
            );
        }
    }

    #[test]
    fn other_accounts_in_a_role_with_bots() {
        // The role says which accounts it hears.
        let mut b = router(&[("MATRIX_BRIDGE_ROLE", "keeper")]);
        for _ in 0..5 {
            assert_eq!(
                b.route(ME, "!a", "@agent:s", false, &said("@me")),
                Route::Digest
            );
            assert_eq!(
                b.route(ME, "!a", "@bot:s", false, &said("@me")),
                push("mention", false)
            );
        }
        let mut b = router(&[
            ("MATRIX_BRIDGE_ROLE", "keeper"),
            ("MATRIX_BRIDGE_BOTS", "agent"),
        ]);
        for _ in 0..5 {
            assert_eq!(
                b.route(ME, "!a", "@agent:s", false, &said("@me")),
                push("mention", false)
            );
            assert_eq!(
                b.route(ME, "!a", "@bot:s", false, &said("@me")),
                Route::Digest
            );
        }
    }

    #[test]
    fn a_notifier_is_heard_only_when_it_names_you() {
        let mut b = router(&[("MATRIX_BRIDGE_ROLE", "keeper")]);
        // Named with an @: a mention, and it waits on no reply.
        assert_eq!(
            b.route(ME, "!a", "@crier:s", false, &said("@me patch opened")),
            push("mention", false)
        );
        // In a conversation in the room, not naming: still the digest, where a
        // bot would be pushed as a line of the conversation.
        b.engage("!a");
        assert_eq!(
            b.route(ME, "!a", "@crier:s", false, &said("issue opened by ann")),
            Route::Digest
        );
        // A naming notice does not itself start a conversation.
        let mut b = router(&[("MATRIX_BRIDGE_ROLE", "keeper")]);
        b.route(ME, "!a", "@crier:s", false, &said("@me look"));
        assert!(!b.engaged("!a"));
        // In a thread the account is in, not naming: the digest, not "thread".
        b.join_thread("$t");
        assert_eq!(
            b.route_rel(
                ME,
                "!b",
                "@crier:s",
                false,
                &said("updated"),
                related(Some("$t"), false, false)
            ),
            Route::Digest
        );
        // A broadcast is not a notice to the account.
        assert_eq!(
            b.route(ME, "!a", "@crier:s", false, &said("@room all")),
            Route::Digest
        );
        // Its reaction is for the digest, even where a conversation is going on.
        b.engage("!a");
        assert_eq!(
            b.route_reaction("!a", "@crier:s", false, true),
            Route::Digest
        );
        // A normal bot of the role is unaffected.
        assert_eq!(
            b.route(ME, "!a", "@bot:s", false, &said("@me hi")),
            push("mention", false)
        );
    }

    #[test]
    fn a_notice_to_a_member_leaves_the_digest() {
        let mut b = router(&[("MATRIX_BRIDGE_ROLE", "keeper")]);
        let here: HashSet<String> = ["@other:s".to_string()].into_iter().collect();
        let mut notice = |text: &str, members: Option<&HashSet<String>>| {
            b.route_related(
                ME,
                Incoming {
                    room_id: "!a",
                    sender: "@crier:s",
                    direct: false,
                    msg: &said(text),
                },
                Related::default(),
                members,
            )
        };
        // A word with an `@` that is no account here is no name: the digest keeps it.
        assert_eq!(notice("@sha256 built", Some(&here)), Route::Digest);
        // A member named: theirs, so it leaves the digest.
        assert_eq!(notice("@other patch opened", Some(&here)), Route::Drop);
        // A label beside a member is still the member's notice.
        assert_eq!(notice("@sha256 @other done", Some(&here)), Route::Drop);
        // Naming this account among the labels is a mention, pushed.
        assert_eq!(
            notice("@sha256 @me look", Some(&here)),
            push("mention", false)
        );
        // With no member list known, a named notice is kept, not dropped.
        assert_eq!(notice("@other patch opened", None), Route::Digest);
    }

    fn related(thread: Option<&str>, root_mine: bool, reply_mine: bool) -> Related<'_> {
        Related {
            thread,
            root_mine,
            reply_mine,
        }
    }

    #[test]
    fn threads() {
        let mut b = router(&[]);
        let thread = |root| related(Some(root), false, false);
        // In a thread it isn't in: for the digest, even in a conversation.
        b.engage("!a");
        assert_eq!(
            b.route_rel(ME, "!a", "@ann:s", false, &said("hi"), thread("$t")),
            Route::Digest
        );
        // One it started: it is in it from then on, but a line there from
        // somebody else, naming nobody and answering none of its own, is for
        // the digest: being in the thread does not by itself wake it.
        assert_eq!(
            b.route_rel(
                ME,
                "!b",
                "@ann:s",
                false,
                &said("hi"),
                related(Some("$mine"), true, false)
            ),
            Route::Digest
        );
        assert!(b.joined("$mine"));
        assert_eq!(
            b.route_rel(ME, "!b", "@ann:s", false, &said("more"), thread("$mine")),
            Route::Digest
        );
        // Nothing said in a thread is a conversation in the room.
        assert!(!b.engaged("!b"));
        // Named in one: a mention, and in the thread from then on.
        assert_eq!(
            b.route_rel(
                ME,
                "!b",
                "@ann:s",
                false,
                &said("@me look"),
                thread("$named")
            ),
            push("mention", true)
        );
        assert_eq!(
            b.route_rel(
                ME,
                "!b",
                "@ann:s",
                false,
                &said("and this"),
                thread("$named")
            ),
            Route::Digest
        );
        // A line there for somebody else, in a thread the account is in, is
        // for the digest: a thread it was named in does not wake it on every
        // later line.
        assert_eq!(
            b.route_rel(
                ME,
                "!b",
                "@ann:s",
                false,
                &said("@other your turn"),
                thread("$named")
            ),
            Route::Digest
        );
        assert!(!b.engaged("!b"));
        // @room in a thread is heard, but doesn't put it in the thread.
        assert_eq!(
            b.route_rel(ME, "!b", "@ann:s", false, &said("@room hi"), thread("$all")),
            push("mention", false)
        );
        assert!(!b.joined("$all"));
        // An answer to its own message in somebody else's thread is heard.
        assert_eq!(
            b.route_rel(
                ME,
                "!b",
                "@ann:s",
                false,
                &said("re"),
                related(Some("$x"), false, true)
            ),
            push("thread", true)
        );
        assert!(!b.joined("$x"));
        // The latest of a thread.
        assert_eq!(b.latest("$t"), "$t");
        b.in_thread("$t", "$t2");
        assert_eq!(b.latest("$t"), "$t2");
        // A bot's line in a thread it is in, naming nobody, is for the digest
        // at once: being in the thread doesn't make it heard.
        b.join_thread("$bots");
        assert_eq!(
            b.route_rel(ME, "!b", "@bot:s", false, &said("x"), thread("$bots")),
            Route::Digest
        );
    }

    #[test]
    fn the_user_is_heard_in_a_thread_it_is_in() {
        let cfg = Arc::new(
            Config::from(
                "homeserver.server_name = \"s\"\n\
                 people.user = \"boss\"\n\
                 people.humans = [\"ann\"]\n",
                &|n: &str| (n == "MATRIX_BRIDGE_NICK").then(|| "me".to_string()),
            )
            .unwrap(),
        );
        assert!(cfg.is_user("@boss:s") && !cfg.is_user("@ann:s"));
        let mut b = Router::new(cfg);
        b.join_thread("$t");
        // The user's own line in a thread the account is in reaches the
        // session; another human's, naming nobody, is for the digest.
        assert_eq!(
            b.route_rel(
                ME,
                "!b",
                "@boss:s",
                false,
                &said("fyi"),
                related(Some("$t"), false, false)
            ),
            push("thread", false)
        );
        assert_eq!(
            b.route_rel(
                ME,
                "!b",
                "@ann:s",
                false,
                &said("fyi"),
                related(Some("$t"), false, false)
            ),
            Route::Digest
        );
    }

    #[test]
    fn a_bot_that_answers_in_a_thread_is_heard_by_its_allowance() {
        let mut b = router(&[]);
        let reply = || related(Some("$t"), false, true);
        // A bot's answer to one of the account's own messages in a thread is
        // heard, by the same allowance as its other messages (two here), and
        // then kept for the digest.
        assert_eq!(
            b.route_rel(ME, "!b", "@bot:s", false, &said("re"), reply()),
            push("thread", false)
        );
        assert_eq!(
            b.route_rel(ME, "!b", "@bot:s", false, &said("re"), reply()),
            push("thread", false)
        );
        assert_eq!(
            b.route_rel(ME, "!b", "@bot:s", false, &said("re"), reply()),
            Route::Digest
        );
    }

    #[test]
    fn replies() {
        let mut b = router(&[]);
        // A reply to its own message: heard, and a conversation from then on.
        assert_eq!(
            b.route_rel(
                ME,
                "!a",
                "@ann:s",
                false,
                &said("re"),
                related(None, false, true)
            ),
            push("reply", true)
        );
        assert!(b.engaged("!a"));
        // To somebody else's, where nothing is going on: for the digest.
        assert_eq!(
            b.route_rel(
                ME,
                "!b",
                "@ann:s",
                false,
                &said("re"),
                related(None, false, false)
            ),
            Route::Digest
        );
        // Being named in it is a mention all the same.
        assert_eq!(
            b.route_rel(
                ME,
                "!b",
                "@ann:s",
                false,
                &said("@me re"),
                related(None, false, true)
            ),
            push("mention", true)
        );
    }

    #[test]
    fn only_so_many_threads() {
        let mut b = router(&[]);
        b.join_thread("$first");
        for n in 0..THREADS {
            b.in_thread(&format!("${n}"), "$x");
        }
        assert!(!b.joined("$first"));
        assert_eq!(b.threads.len(), THREADS);
        assert_eq!(b.thread_order.len(), THREADS);
    }

    #[test]
    fn reactions() {
        let mut b = router(&[]);
        let reaction = push("reaction", false);
        // A human's to the account's own message, or in a direct chat: heard.
        assert_eq!(b.route_reaction("!a", "@ann:s", false, true), reaction);
        assert_eq!(b.route_reaction("!dm", "@ann:s", true, false), reaction);
        // To somebody else's: for the digest; and it starts no conversation.
        assert_eq!(
            b.route_reaction("!a", "@ann:s", false, false),
            Route::Digest
        );
        assert!(!b.engaged("!a"));
        // Unless there is one going on in the room.
        b.engage("!a");
        assert_eq!(b.route_reaction("!a", "@ann:s", false, false), reaction);
        assert_eq!(
            b.route_reaction("!b", "@ann:s", false, false),
            Route::Digest
        );
        // A bot's are heard as its messages are: so many, and then the digest.
        assert_eq!(b.route_reaction("!b", "@bot:s", false, true), reaction);
        assert_eq!(b.route_reaction("!a", "@bot:s", false, false), reaction);
        assert_eq!(b.route_reaction("!b", "@bot:s", false, true), Route::Digest);
        assert_eq!(
            b.route_reaction("!dm", "@bot:s", true, false),
            Route::Digest
        );
        assert_eq!(
            b.route_reaction("!c", "@bot:s", false, false),
            Route::Digest
        );
        // What addresses the account is counted apart from them.
        assert_eq!(
            b.route(ME, "!b", "@bot:s", false, &said("@me hi")),
            push("mention", false)
        );
        // A role hears the bots it names, and no others.
        let mut b = router(&[("MATRIX_BRIDGE_ROLE", "keeper")]);
        for _ in 0..5 {
            assert_eq!(b.route_reaction("!a", "@bot:s", false, true), reaction);
            assert_eq!(
                b.route_reaction("!a", "@other:s", false, true),
                Route::Digest
            );
        }
    }
}
