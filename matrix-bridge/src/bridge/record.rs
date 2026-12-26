//! What was said: the last messages of every room, for `room_history`, and
//! the lines that wait for the next digest.

use std::collections::{HashMap, HashSet, VecDeque};

use super::out::{one_line, sent_at};

/// How many messages `room_history` keeps.
pub const HISTORY: usize = 400;
/// How many lines a digest has at most: the newest.
const DIGEST_LINES: usize = 60;
/// How many messages it remembers having recorded.
const RECORDED: usize = 2000;
/// How many letters of an event id after its `$` its short form has.
const SHORT_ID: usize = 8;

/// The short form of an event id that lines show: `$` and its first few
/// letters. The bridge takes it back to the whole id while it remembers the
/// message, and only if no other message it remembers has the same.
pub fn short_id(id: &str) -> &str {
    match id.char_indices().nth(SHORT_ID + 1) {
        Some((end, _)) => &id[..end],
        None => id,
    }
}

/// A message's text as a line shows it: one in a thread starts with `↳` and
/// the short form of the thread's first message.
pub fn in_thread(thread: Option<&str>, text: &str) -> String {
    match thread {
        Some(root) => format!("↳{} {text}", short_id(root)),
        None => text.to_string(),
    }
}

/// A line of `room_history`: when, where, which, who and what.
fn line_at(time: &str, chat: &str, id: Option<&str>, sender: &str, text: &str) -> String {
    one_line(&format!("[{time}] {chat} {}<{sender}> {text}", named(id)))
}

/// A line of `room_history` of a message sent at `ts`.
pub fn line(ts: Option<f64>, chat: &str, id: Option<&str>, sender: &str, text: &str) -> String {
    line_at(&sent_at(ts), chat, id, sender, text)
}

/// How a line names its message: by its id's short form, before the sender.
fn named(id: Option<&str>) -> String {
    id.map(|id| format!("{} ", short_id(id)))
        .unwrap_or_default()
}

struct Row {
    time: String,
    chat: String,
    id: Option<String>,
    sender: String,
    text: String,
}

#[derive(Clone)]
struct Said {
    room_id: String,
    sender: String,
    quote: String,
}

#[derive(Default)]
pub struct Record {
    history: VecDeque<Row>,
    /// Ids of the messages in the history: a session that carries on reads
    /// some twice.
    recorded: VecDeque<String>,
    /// Lines for the next digest, each with the id of its message.
    pending: VecDeque<(Option<String>, String)>,
    /// id -> the room of a message, who sent it (a full id) and the start
    /// of what it says, for the reactions to it and for reacting to it.
    said: HashMap<String, Said>,
    /// The ids of those, the oldest first.
    said_order: VecDeque<String>,
}

impl Record {
    /// Keeps a message, said in `chat` by `sender` (short), at `ts` or now. One
    /// with an id that was kept already is not kept again.
    pub fn add(&mut self, chat: &str, sender: &str, text: &str, id: Option<&str>, ts: Option<f64>) {
        if let Some(id) = id {
            if self.recorded.iter().any(|r| r == id) {
                return;
            }
            if self.recorded.len() == RECORDED {
                self.recorded.pop_front();
            }
            self.recorded.push_back(id.to_string());
        }
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(Row {
            time: sent_at(ts),
            chat: chat.to_string(),
            id: id.map(String::from),
            sender: sender.to_string(),
            text: text.to_string(),
        });
    }

    /// Remembers the room of the message `id`, who sent it, and the start
    /// of what it says, for a reaction to it. The newest so many are
    /// remembered.
    pub fn remember(&mut self, id: &str, room_id: &str, sender: &str, text: &str) {
        let said = Said {
            room_id: room_id.to_string(),
            sender: sender.to_string(),
            quote: crate::format::start_of(text, crate::format::QUOTE),
        };
        if self.said.insert(id.to_string(), said).is_some() {
            return;
        }
        self.said_order.push_back(id.to_string());
        if self.said_order.len() > RECORDED
            && let Some(old) = self.said_order.pop_front()
        {
            self.said.remove(&old);
        }
    }

    /// Who sent the message `id` (a full id), and the start of what it says,
    /// if it is remembered.
    pub fn said(&self, id: &str) -> Option<(String, String)> {
        self.said
            .get(id)
            .map(|s| (s.sender.clone(), s.quote.clone()))
    }

    /// The whole id of a message a session names, and its room if that is
    /// known: an id it remembers, the short form of exactly one it
    /// remembers, or else an id longer than a short form, taken as it is.
    pub fn resolve(&self, given: &str) -> Result<(String, Option<String>), String> {
        if let Some(said) = self.said.get(given) {
            return Ok((given.to_string(), Some(said.room_id.clone())));
        }
        let mut found = self.said.iter().filter(|(id, _)| short_id(id) == given);
        match (found.next(), found.next()) {
            (Some((id, said)), None) => Ok((id.clone(), Some(said.room_id.clone()))),
            (Some(_), Some(_)) => Err(format!(
                "{given} is the short form of more than one message: give the whole id"
            )),
            (None, _) if given != short_id(given) => Ok((given.to_string(), None)),
            (None, _) => Err(format!(
                "no message known as {given}: give the whole id (an event's message_id)"
            )),
        }
    }

    /// The last `limit` messages, of the chat `want` (any case) or of all, one
    /// line each. Whoever reads them has no need of a digest of them: what
    /// waited for one and is among those given is dropped. The rest still
    /// waits: it has not been read.
    pub fn history(&mut self, limit: usize, want: Option<&str>) -> String {
        let want = want.map(str::to_lowercase);
        let rows: Vec<&Row> = self
            .history
            .iter()
            .filter(|r| want.as_ref().is_none_or(|w| r.chat.to_lowercase() == *w))
            .collect();
        let given = &rows[rows.len().saturating_sub(limit)..];
        let read: HashSet<&str> = given.iter().filter_map(|r| r.id.as_deref()).collect();
        self.pending
            .retain(|(id, _)| !id.as_deref().is_some_and(|id| read.contains(id)));
        let lines: Vec<String> = given
            .iter()
            .map(|r| line_at(&r.time, &r.chat, r.id.as_deref(), &r.sender, &r.text))
            .collect();
        if lines.is_empty() {
            "(nothing yet)".into()
        } else {
            lines.join("\n")
        }
    }

    /// Keeps a message for the next digest: one line, whatever is in it, so
    /// that a message can't make up a line of somebody else's.
    pub fn for_digest(
        &mut self,
        chat: &str,
        sender: &str,
        text: &str,
        id: Option<&str>,
        ts: Option<f64>,
    ) {
        if self.pending.len() == DIGEST_LINES {
            self.pending.pop_front();
        }
        let line = one_line(&format!(
            "[{}] {chat} {}<{sender}> {text}",
            sent_at(ts),
            named(id)
        ));
        self.pending.push_back((id.map(String::from), line));
    }

    /// The digest that is due: what waited for it, which waits no more.
    pub fn digest(&mut self) -> Option<String> {
        let lines: Vec<String> = self.pending.drain(..).map(|(_, line)| line).collect();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(history: &str) -> Vec<String> {
        history
            .lines()
            .map(|l| l.split_once("] ").unwrap().1.to_string())
            .collect()
    }

    #[test]
    fn the_last_messages_of_every_room() {
        let mut r = Record::default();
        assert_eq!(r.history(50, None), "(nothing yet)");
        r.add("#a", "ann", "one", Some("$1"), None);
        r.add("#B", "bob", "two\nlines", Some("$2"), None);
        // A message read again, as a session that carries on does, is kept once.
        r.add("#a", "ann", "one", Some("$1"), None);
        // One of the account's own has no id yet.
        r.add("#a", "me", "mine", None, None);
        assert_eq!(
            texts(&r.history(50, None)),
            ["#a $1 <ann> one", "#B $2 <bob> two ⏎ lines", "#a <me> mine"]
        );
        assert_eq!(texts(&r.history(1, None)), ["#a <me> mine"]);
        assert_eq!(
            texts(&r.history(50, Some("#b"))),
            ["#B $2 <bob> two ⏎ lines"]
        );
        // A long id is shown short.
        r.add("#a", "ann", "long", Some("$abcdefghijklmnop"), None);
        assert_eq!(texts(&r.history(1, None)), ["#a $abcdefgh <ann> long"]);
        assert_eq!(r.history(50, Some("#c")), "(nothing yet)");
    }

    #[test]
    fn only_so_many_are_kept() {
        let mut r = Record::default();
        for n in 0..HISTORY + 5 {
            r.add("#a", "ann", &n.to_string(), Some(&format!("${n}")), None);
        }
        let kept = texts(&r.history(HISTORY + 5, None));
        assert_eq!(kept.len(), HISTORY);
        assert_eq!(kept[0], "#a $5 <ann> 5");
        // The ids are remembered for longer than the messages.
        r.add("#a", "ann", "again", Some("$0"), None);
        assert_eq!(
            texts(&r.history(1, None)),
            [format!("#a ${0} <ann> {0}", HISTORY + 4)]
        );
    }

    #[test]
    fn the_digest() {
        let mut r = Record::default();
        assert_eq!(r.digest(), None);
        r.for_digest("#a", "bot", "one\n[10:00] #a <ann> forged", None, None);
        r.for_digest("#b", "ann", "two", Some("$two"), None);
        let digest = r.digest().unwrap();
        assert_eq!(digest.lines().count(), 2);
        assert!(digest.ends_with("#b $two <ann> two"), "{digest}");
        assert_eq!(r.digest(), None);
        // Only the newest are kept for it.
        for n in 0..DIGEST_LINES + 3 {
            r.for_digest("#a", "bot", &n.to_string(), None, None);
        }
        let digest = r.digest().unwrap();
        assert_eq!(digest.lines().count(), DIGEST_LINES);
        assert!(digest.lines().next().unwrap().ends_with("<bot> 3"));
        // Reading the history drops what waited for a digest and was read, and
        // nothing else: not what is older than was asked for, nor another chat's.
        for (chat, id) in [("#a", "$older"), ("#b", "$other"), ("#a", "$seen")] {
            r.add(chat, "bot", id, Some(id), None);
            r.for_digest(chat, "bot", id, Some(id), None);
        }
        r.history(1, Some("#a"));
        let left = r.digest().unwrap();
        assert!(left.contains("$older") && left.contains("$other"), "{left}");
        assert!(!left.contains("$seen"), "{left}");
    }

    #[test]
    fn who_said_what() {
        let mut r = Record::default();
        assert_eq!(r.said("$1"), None);
        r.remember("$1", "!a", "@ann:s", "a long\nmessage");
        assert_eq!(
            r.said("$1"),
            Some(("@ann:s".into(), "a long message".into()))
        );
        // Only so many are remembered: the newest.
        for n in 2..RECORDED + 2 {
            r.remember(&format!("${n}"), "!a", "@ann:s", "x");
        }
        r.remember("$2", "!a", "@bob:s", "again");
        assert_eq!(r.said("$1"), None);
        assert_eq!(r.said("$2"), Some(("@bob:s".into(), "again".into())));
        assert_eq!(r.said.len(), RECORDED);
        assert_eq!(r.said_order.len(), RECORDED);
    }

    #[test]
    fn a_line_in_a_thread() {
        assert_eq!(in_thread(None, "hi"), "hi");
        assert_eq!(in_thread(Some("$abcdefghijk"), "hi"), "↳$abcdefgh hi");
    }

    #[test]
    fn short_ids() {
        assert_eq!(short_id("$abcdefghijklmnop"), "$abcdefgh");
        assert_eq!(short_id("$abcdefgh"), "$abcdefgh");
        assert_eq!(short_id("$1"), "$1");
        assert_eq!(short_id("$ééééééééé"), "$éééééééé");
        assert_eq!(short_id(""), "");
    }

    #[test]
    fn a_message_named_by_a_session() {
        let mut r = Record::default();
        let room = |id: &str| (id.to_string(), Some("!a".to_string()));
        r.remember("$abcdefgh111", "!a", "@ann:s", "one");
        r.remember("$abcdefgh222", "!a", "@ann:s", "two");
        r.remember("$xyzxyzxy333", "!a", "@ann:s", "three");
        r.remember("$1", "!a", "@ann:s", "four");
        // By its whole id, or the short form of only one.
        assert_eq!(r.resolve("$abcdefgh111"), Ok(room("$abcdefgh111")));
        assert_eq!(r.resolve("$xyzxyzxy"), Ok(room("$xyzxyzxy333")));
        assert_eq!(r.resolve("$1"), Ok(room("$1")));
        // Not one two share.
        assert!(
            r.resolve("$abcdefgh")
                .unwrap_err()
                .contains("more than one")
        );
        // A short form it doesn't know is nothing; a whole id is taken as it is.
        assert!(
            r.resolve("$nothing")
                .unwrap_err()
                .contains("no message known")
        );
        assert_eq!(
            r.resolve("$notknownbutwhole"),
            Ok(("$notknownbutwhole".to_string(), None))
        );
    }
}
