//! What a sync has: invitations, the rooms' state, and their messages, each
//! delivered to the session as the router says, or kept for the digest.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use super::out::{digest_meta, guarded, is_late, one_line, push, sent_at};
use super::record::{Keep, Line, short_id};
use super::router::{Incoming, Related, Route};
use super::{Bridge, media};
use crate::config::{bare, short};
use crate::error::{Error, log_err};
use crate::events::{self, Event, Message, Reaction, Relation, State};
use crate::format;
use crate::matrix::Client;

impl Bridge {
    /// Push something the session is woken for, noting the wake so that a
    /// digest can ride it rather than make a wake of its own.
    fn wake(&self, text: &str, meta: Map<String, Value>) -> Result<(), Error> {
        self.woke.store(true, std::sync::atomic::Ordering::Relaxed);
        push(&self.cfg, text, meta)
    }

    /// Tells the session its view of a room is incomplete: a sync was limited,
    /// or messages were taken from the room's history. It is the one line that
    /// says the session's picture is not whole, so it is never simply dropped.
    /// With the digest on it waits there and rides the next wake, one line per
    /// room, the newest kept. With the digest off there is no digest to carry
    /// it, so it goes at once -- before the messages it precedes, carrying the
    /// room's chat id, as it did before the digest.
    pub(super) fn incomplete(&self, room: &str, name: &str, text: &str) -> Result<(), Error> {
        if self.cfg.digest > 0 {
            self.st().record.note(room, text);
            Ok(())
        } else {
            push(&self.cfg, text, digest_meta(Some(name)))
        }
    }

    /// Puts back the digest's backlog kept with the place at the last start: a
    /// note as it is, a message by fetching it again, so no message's text is
    /// written to disk. The line is made plain -- room, sender, time and body,
    /// with the thread's id in front so an answer still has it, but no caption.
    /// Counted among the left-out: a message the server no longer gives, one
    /// that isn't an `m.room.message` (a reaction's line, say), and whatever a
    /// slow server hasn't given within `RESTORE_WAIT` in all, so a start is held
    /// up no longer than that. Done before the session is served, so what is
    /// restored rides the first wake like the rest.
    pub(super) async fn restore_backlog(&self, client: &Client, saved: &Value) {
        const RESTORE_WAIT: Duration = Duration::from_secs(10);
        let deadline = Instant::now() + RESTORE_WAIT;
        let omitted = saved.get("omitted").and_then(Value::as_u64).unwrap_or(0) as usize;
        let mut missed = 0;
        for entry in saved
            .get("lines")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let keep = entry
                .get("keep")
                .and_then(|k| serde_json::from_value(k.clone()).ok())
                .unwrap_or(Keep::Normal);
            let Some(room) = entry.get("room").and_then(Value::as_str) else {
                continue;
            };
            if let Some(text) = entry.get("text").and_then(Value::as_str) {
                self.st().record.restore_note(room, text, keep);
                continue;
            }
            let Some(id) = entry.get("id").and_then(Value::as_str) else {
                missed += 1;
                continue;
            };
            let ts = entry.get("ts").and_then(Value::as_f64);
            let left = deadline.saturating_duration_since(Instant::now());
            let event = if left.is_zero() {
                None
            } else {
                tokio::time::timeout(left, client.event(room, id))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .and_then(|v| serde_json::from_value::<Event>(v).ok())
                    .filter(|e| e.is("m.room.message"))
            };
            let made = event.as_ref().and_then(|e| {
                let msg = Message::read(&e.content, &self.cfg.mark).ok()?;
                if msg.body.is_empty() {
                    return None; // deleted meanwhile: left out, not an empty line
                }
                let thread = Relation::read(&e.content);
                let thread = thread.as_ref().and_then(Relation::thread);
                let sender = e.sender.clone().unwrap_or_default();
                Some((sender, super::record::in_thread(thread, &msg.body)))
            });
            match made {
                Some((sender, body)) => {
                    let chat = self.st().rooms.name(room);
                    self.st().record.for_digest(Line {
                        room,
                        chat: &chat,
                        sender: short(&sender),
                        text: &body,
                        id: Some(id),
                        ts,
                        keep,
                    });
                }
                None => missed += 1,
            }
        }
        self.st().record.left_out(omitted + missed);
    }

    /// Takes in one sync. `replay` is of things as they are at a start, of
    /// which nothing is delivered. Only the session's end is an error: what
    /// else goes wrong costs the event it goes wrong with.
    pub(super) async fn handle(
        self: &Arc<Self>,
        client: &Client,
        r: &events::Sync,
        replay: bool,
        resumed: bool,
        limit: u32,
    ) -> Result<(), Error> {
        // What is done here for one invitation, one room or one message is
        // done under a guard: a panic costs that one, and the place moves on.
        let faulty = |what: String, panic: String| {
            log_err(format!("skipped {what}: a fault of the bridge: {panic}"));
        };
        if let Err(panic) =
            guarded(async { self.st().rooms.learn_account_data(&r.account_data.events) }).await
        {
            faulty("what the account keeps about its rooms".into(), panic);
        }
        for (room_id, invited) in &r.rooms.invite {
            // One that was waiting when a session carries on came in between.
            let announce = !replay || resumed;
            let handled =
                guarded(self.on_invite(client, room_id, &invited.invite_state.events, announce))
                    .await;
            match handled.unwrap_or_else(|panic| {
                Err(Error::Other(format!("a fault of the bridge: {panic}")))
            }) {
                Err(Error::Gone) => return Err(Error::Gone),
                Err(e) => log_err(format!("skipped an invitation to {room_id}: {e}")),
                Ok(()) => {}
            }
        }
        for (room_id, room) in &r.rooms.join {
            let learnt = guarded(async {
                let mut st = self.st();
                let events = room.state.events.iter().chain(&room.timeline.events);
                st.rooms.learn(&client.me, room_id, events);
                st.joined.insert(room_id.clone());
            });
            if let Err(panic) = learnt.await {
                faulty(format!("the state of {room_id}"), panic);
            }
        }
        for room_id in &r.rooms.leave {
            self.st().joined.remove(room_id);
        }
        for room_id in r.rooms.join.keys() {
            match guarded(self.say_encrypted(client, room_id)).await {
                Err(panic) => faulty(format!("that {room_id} is encrypted"), panic),
                Ok(Err(Error::Gone)) => return Err(Error::Gone),
                // Said at the next thing that comes from the room.
                Ok(Err(e)) => log_err(format!("can't say that {room_id} is encrypted: {e}")),
                Ok(Ok(())) => {}
            }
        }
        for (room_id, room) in &r.rooms.join {
            // Each event is read by itself: one that can't be costs only itself.
            let events: Vec<Result<Event, String>> = room
                .timeline
                .events
                .iter()
                .map(|e| Event::read(e))
                .collect();
            let mut events = events.as_slice();
            if !replay {
                let mut st = self.st();
                if !events.is_empty() {
                    st.recheck.active(room_id, Instant::now());
                }
                // Older messages are left out knowingly where the account has
                // just come in, and where the server gave only the newest:
                // they are not what a sync passed over.
                let last = events
                    .iter()
                    .rev()
                    .find_map(|e| e.as_ref().ok()?.event_id.clone());
                if (room.timeline.limited || st.invited.contains(room_id))
                    && let Some(last) = last
                {
                    st.handled.taken_up_to(room_id, &last);
                } else if let Some(first) = events
                    .iter()
                    .find_map(|e| e.as_ref().ok()?.event_id.clone())
                {
                    st.handled.known_from(room_id, &first);
                }
            }
            if !replay && self.st().invited.remove(room_id) {
                // All of a room's messages are new to someone who has just come
                // in: only the last few are for them.
                events = &events[last_messages(events, self.cfg.new_room)..];
            } else if !replay && room.timeline.limited && !self.passive {
                // More was said than a sync gives, or than there was room for
                // in one: a line that says so. With the digest on it rides a
                // wake rather than making one; with the digest off it goes at
                // once (see `incomplete`).
                let name = one_line(&self.room_name(room_id));
                let text = format!(
                    "[{}] {name}: more was said here than the newest {limit} messages of it: \
                     older ones were skipped",
                    sent_at(None),
                );
                self.incomplete(room_id, &name, &text)?;
            }
            for event in events {
                let result = match event {
                    Ok(event) if is_delivered(event) => {
                        let handled =
                            guarded(self.on_event(client, room_id, event, replay, false)).await;
                        let outcome = handled.unwrap_or_else(|panic| {
                            Err(Error::Other(format!("a fault of the bridge: {panic}")))
                        });
                        // Dealt with, however it went, unless the session has
                        // gone: it is not looked for in the room's history.
                        if !replay
                            && !matches!(outcome, Err(Error::Gone))
                            && let Some(id) = &event.event_id
                        {
                            self.st().handled.mark(room_id, id);
                        }
                        outcome.map_err(|e| (event.id().to_string(), e))
                    }
                    Ok(_) => Ok(()),
                    Err(e) => Err(("an event".to_string(), Error::Other(e.clone()))),
                };
                match result {
                    Err((_, Error::Gone)) => return Err(Error::Gone),
                    // Each start reads the last messages again: it says so once.
                    // An event that was not handled is passed over, and the
                    // place moves on past it.
                    Err((id, e)) if !replay => {
                        log_err(format!("skipped {id} in {}: {e}", self.room_name(room_id)))
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    /// Says of an encrypted room that nothing in it can be read: in the room,
    /// and to the session. Once: the account's data for the room keeps that it
    /// was, for the bridges after this one.
    async fn say_encrypted(&self, client: &Client, room_id: &str) -> Result<(), Error> {
        let name = {
            let st = self.st();
            if self.passive
                || !st.rooms.encrypted.contains(room_id)
                || st.told_encrypted.contains(room_id)
            {
                return Ok(());
            }
            st.rooms.name(room_id)
        };
        if !client.told_encrypted(room_id).await? {
            let elsewhere: Vec<String> = self
                .cfg
                .rooms
                .iter()
                .filter(|r| r.autojoin)
                .map(|r| format!("#{}, ", r.alias))
                .collect();
            let text = format!(
                "[auto] This room is encrypted, and {} can't read encrypted messages: nothing \
                 said here reaches it. Write to it in {}or in a chat that it starts.",
                self.cfg.nick,
                elsewhere.concat()
            );
            client.send_auto(room_id, &text, "encrypted", None).await?;
            self.st().told_encrypted.insert(room_id.to_string());
            self.tell(&format!(
                "{name} is encrypted: nothing said there can be read or is delivered, and the \
                 room was told so. A message to a person goes to a chat that isn't"
            ))?;
            client.tell_encrypted(room_id).await?;
        }
        self.st().told_encrypted.insert(room_id.to_string());
        Ok(())
    }

    /// Joins a room one of the humans invites the account to, and says so.
    async fn on_invite(
        &self,
        client: &Client,
        room_id: &str,
        events: &[events::Raw],
        announce: bool,
    ) -> Result<(), Error> {
        let mine = events
            .iter()
            .filter_map(|e| Event::read(e).ok())
            .find_map(|e| match e.state() {
                Some(State::Member(member)) if member.user == client.me => {
                    Some((e.sender, member.direct))
                }
                _ => None,
            });
        let Some((Some(sender), direct)) = mine else {
            return Ok(());
        };
        if !self.cfg.is_human(&sender) {
            return Ok(());
        }
        client
            .join(room_id)
            .await
            .map_err(|e| Error::Other(format!("join invite: {e}")))?;
        let name = {
            let mut st = self.st();
            st.rooms.learn(&client.me, room_id, events.iter());
            st.joined.insert(room_id.to_string());
            st.invited.insert(room_id.to_string());
            if direct {
                st.rooms.set_direct(room_id, &sender);
            }
            st.rooms.name(room_id)
        };
        if direct && let Err(e) = client.add_direct(&sender, room_id).await {
            log_err(format!("can't record the direct chat with {sender}: {e}"));
        }
        // A passive bridge leaves saying so to the one that delivers.
        if announce && !self.passive {
            let mut meta = Map::new();
            meta.insert("kind".into(), json!("invite"));
            meta.insert("sender".into(), json!(bare(&sender)));
            meta.insert("chat_id".into(), json!(name));
            self.wake(&format!("{} invited you to {name}", short(&sender)), meta)?;
        }
        Ok(())
    }

    /// Delivers a message or a reaction of somebody else as the router says.
    /// `late` is one recovered from a room's history.
    pub(super) async fn on_event(
        self: &Arc<Self>,
        client: &Client,
        room_id: &str,
        event: &Event,
        replay: bool,
        late: bool,
    ) -> Result<(), Error> {
        if event.is("m.reaction") {
            self.on_reaction(client, room_id, event, replay, late).await
        } else {
            self.on_message(client, room_id, event, replay, late).await
        }
    }

    /// Delivers a message of somebody else as the router says.
    async fn on_message(
        self: &Arc<Self>,
        client: &Client,
        room_id: &str,
        event: &Event,
        replay: bool,
        late: bool,
    ) -> Result<(), Error> {
        let cfg = &self.cfg;
        let sender = event.sender.clone().unwrap_or_default();
        let relation = Relation::read(&event.content);
        let thread = relation.as_ref().and_then(Relation::thread);
        if sender == client.me {
            // Not delivered, but known: a reaction to it is to the account,
            // and so is what is said in a thread it wrote in.
            if let (Some(id), Ok(msg)) = (
                &event.event_id,
                Message::read(&event.content, &self.cfg.mark),
            ) {
                let mut st = self.st();
                st.record.remember(id, room_id, &sender, &said(&msg));
                if let Some(root) = thread {
                    st.router.join_thread(root);
                    st.router.in_thread(root, id);
                }
            }
            return Ok(());
        }
        // One that was recovered from a room's history may come in a sync
        // after all: it is dealt with once.
        if !replay && !late && self.dealt_with(room_id, event) {
            return Ok(());
        }
        let msg = Message::read(&event.content, &self.cfg.mark).map_err(Error::Other)?;
        if let (Some(root), Some(id)) = (thread, &event.event_id) {
            self.st().router.in_thread(root, id);
        }
        if replay {
            // Not fetched: nobody is shown a message from before the start.
            self.record(room_id, &sender, &said(&msg), Some(event), thread);
            return Ok(());
        }
        let text = match msg.media() {
            Some(kind) => media::save(client, cfg, kind, &msg).await,
            None => msg.body.clone(),
        };
        self.record(room_id, &sender, &text, Some(event), thread);
        let human = cfg.is_human(&sender);
        let ts = event.origin_server_ts;
        // What it answers, if the sender chose it: a thread's fallback is
        // only its latest message.
        let answers = match &relation {
            Some(Relation::Thread {
                in_reply_to: Some(to),
                falling_back: false,
                ..
            })
            | Some(Relation::Reply { to }) => Some(to.as_str()),
            _ => None,
        };
        // Whose its thread's root and what it answers are, from the record,
        // or else from the homeserver: one from before the bridge last
        // started is not in the record. Fetched at once (each is then
        // remembered), so a slow server holds it up only once.
        let reply_to = relation.as_ref().and_then(Relation::in_reply_to);
        let known = |id: &str| self.st().record.said(id).is_some();
        let root_unknown = thread.filter(|id| !known(id));
        let reply_unknown = reply_to.filter(|id| !known(id));
        let reply_unknown = reply_unknown.filter(|id| Some(*id) != root_unknown);
        tokio::join!(
            async {
                if let Some(id) = root_unknown {
                    self.fetch_said(client, room_id, id).await;
                }
            },
            async {
                if let Some(id) = reply_unknown {
                    self.fetch_said(client, room_id, id).await;
                }
            },
        );
        let (chat, route, joined_now) = {
            let mut st = self.st();
            let chat = st.rooms.name(room_id);
            let direct = st.rooms.direct.contains_key(room_id);
            let mine = |id: Option<&str>| {
                id.and_then(|id| st.record.said(id))
                    .is_some_and(|(by, _)| by == client.me)
            };
            let related = Related {
                thread,
                root_mine: mine(thread),
                reply_mine: mine(reply_to),
            };
            let was_in = thread.is_some_and(|root| st.router.joined(root));
            let members = st.rooms.members_of(room_id).cloned();
            let route = st.router.route_related(
                &client.me,
                Incoming {
                    room_id,
                    sender: &sender,
                    direct,
                    msg: &msg,
                },
                related,
                members.as_ref(),
            );
            let joined_now = !was_in
                && related.thread.is_some_and(|root| st.router.joined(root))
                && matches!(
                    route,
                    Route::Push {
                        kind: "mention",
                        ..
                    }
                );
            if route == Route::Digest {
                st.record.for_digest(Line {
                    room: room_id,
                    chat: &chat,
                    sender: short(&sender),
                    text: &super::record::in_thread(thread, &text),
                    id: event.event_id.as_deref(),
                    ts,
                    keep: self.keep(&sender),
                });
            }
            (chat, route, joined_now)
        };
        let Route::Push { kind, wants_reply } = route else {
            return Ok(());
        };
        let mut meta = Map::new();
        meta.insert("sender".into(), json!(bare(&sender)));
        meta.insert("human".into(), json!(if human { "yes" } else { "no" }));
        meta.insert("chat_id".into(), json!(chat));
        if let Some(id) = &event.event_id {
            meta.insert("message_id".into(), json!(id));
        }
        let mut text = text;
        // What it answers, and, named in a thread for the first time, what
        // was said in it before, as far as each can be had in a few seconds.
        // They are fetched at once, so that a slow server holds it up only
        // once.
        let root_about = async {
            match thread {
                Some(root) => self.about(client, room_id, root).await,
                None => None,
            }
        };
        let before = async {
            match (thread, joined_now) {
                (Some(root), true) => self.thread_before(client, room_id, root, event).await,
                _ => None,
            }
        };
        let reply_about = async {
            match answers {
                Some(to) => self.about(client, room_id, to).await,
                None => None,
            }
        };
        let (about, before, reply_about) = tokio::join!(root_about, before, reply_about);
        if let Some(root) = thread {
            meta.insert("thread_root".into(), json!(root));
            if let Some(about) = &about {
                meta.insert("thread_of".into(), json!(about));
            }
            if let Some(mut lines) = before {
                let first = self.st().record.said(root);
                if let Some((by, quote)) = first {
                    lines.insert(0, thread_line(root, &by, &quote));
                }
                if !lines.is_empty() {
                    text = format!("{text}\n\nEarlier in this thread:\n{}", lines.join("\n"));
                }
            }
        }
        if let Some(to) = answers {
            meta.insert("in_reply_to".into(), json!(to));
            if let Some(about) = reply_about {
                meta.insert("in_reply_to_of".into(), json!(about));
            }
        }
        if late || is_late(ts, cfg.late) {
            // It was sent while the bridge was down, or couldn't reach the
            // server, or the server's sync had passed it over.
            meta.insert("sent".into(), json!(sent_at(ts)));
        }
        meta.insert("kind".into(), json!(kind));
        if !self.passive {
            self.wake(&text, meta)?;
            if let Some(id) = &event.event_id {
                // Said by the by: the next message doesn't wait for it.
                let _ = self.receipts.0.send((room_id.to_string(), id.clone()));
            }
        }
        // The "busy" note is for the user alone: only their message, left
        // unanswered, is told it is queued. Another's wants_reply still keeps
        // its place in a conversation; it just brings no note.
        if wants_reply && self.cfg.is_user(&sender) {
            self.expect_reply(room_id, thread);
        }
        Ok(())
    }

    /// Whose the message `id` is and the start of it, as a line: `ann:
    /// "the start"`. Fetched if it isn't known; nothing if it can't be had.
    async fn about(&self, client: &Client, room_id: &str, id: &str) -> Option<String> {
        let known = self.st().record.said(id);
        let (by, quote) = match known {
            Some(known) => known,
            None => self.fetch_said(client, room_id, id).await?,
        };
        let by = if by.is_empty() { "?" } else { bare(&by) };
        Some(format!("{by}: \"{quote}\""))
    }

    /// The last few replies in the thread of `root` before `event`, a line
    /// each, oldest first. Nothing if they can't be had in a few seconds.
    async fn thread_before(
        &self,
        client: &Client,
        room_id: &str,
        root: &str,
        event: &Event,
    ) -> Option<Vec<String>> {
        let want = self.cfg.thread_context;
        if want == 0 {
            return None;
        }
        let replies = match client.thread(room_id, root, want + 1).await {
            Ok(replies) => replies,
            Err(e) => {
                log_err(format!(
                    "can't fetch the thread of {root} in {}: {e}",
                    self.room_name(room_id)
                ));
                return None;
            }
        };
        let mut lines: Vec<String> = replies
            .into_iter()
            .filter_map(|v| serde_json::from_value::<Event>(v).ok())
            .filter(|e| e.is("m.room.message") && e.event_id != event.event_id)
            .take(want)
            .filter_map(|e| {
                let id = e.event_id.clone()?;
                let by = e.sender.clone().unwrap_or_default();
                let text = said(&Message::read(&e.content, &self.cfg.mark).ok()?);
                self.st().record.remember(&id, room_id, &by, &text);
                Some(thread_line(&id, &by, &text))
            })
            .collect();
        lines.reverse();
        Some(lines)
    }

    /// Whether an event was dealt with already.
    fn dealt_with(&self, room_id: &str, event: &Event) -> bool {
        event
            .event_id
            .as_ref()
            .is_some_and(|id| self.st().handled.is_handled(room_id, id))
    }

    /// Delivers a reaction of somebody else as the router says: who reacted,
    /// with what, to whose message, and the start of it, as far as that can
    /// be known. One that was taken back (redacted) is nothing.
    async fn on_reaction(
        self: &Arc<Self>,
        client: &Client,
        room_id: &str,
        event: &Event,
        replay: bool,
        late: bool,
    ) -> Result<(), Error> {
        let cfg = &self.cfg;
        let sender = event.sender.clone().unwrap_or_default();
        if sender == client.me {
            return Ok(());
        }
        if !replay && !late && self.dealt_with(room_id, event) {
            return Ok(());
        }
        let Some(reaction) = Reaction::read(&event.content).map_err(Error::Other)? else {
            return Ok(());
        };
        let known = self.st().record.said(&reaction.event_id);
        let known = match known {
            Some(known) => Some(known),
            // Not fetched at a start: what isn't delivered needs no quote.
            None if replay => None,
            None => self.fetch_said(client, room_id, &reaction.event_id).await,
        };
        let (to, quote) = match &known {
            Some((to, quote)) => (
                Some(to.as_str()).filter(|t| !t.is_empty()),
                Some(quote.as_str()),
            ),
            None => (None, None),
        };
        let text = format::reacted(&reaction.key, to.map(bare), quote);
        self.record(room_id, &sender, &text, Some(event), None);
        if replay {
            return Ok(());
        }
        let human = cfg.is_human(&sender);
        let ts = event.origin_server_ts;
        let mine = to == Some(client.me.as_str());
        let (chat, route) = {
            let mut st = self.st();
            let chat = st.rooms.name(room_id);
            let direct = st.rooms.direct.contains_key(room_id);
            let route = st.router.route_reaction(room_id, &sender, direct, mine);
            if route == Route::Digest {
                st.record.for_digest(Line {
                    room: room_id,
                    chat: &chat,
                    sender: short(&sender),
                    text: &text,
                    id: event.event_id.as_deref(),
                    ts,
                    keep: self.keep(&sender),
                });
            }
            (chat, route)
        };
        let Route::Push { kind, .. } = route else {
            return Ok(());
        };
        let mut meta = Map::new();
        meta.insert("sender".into(), json!(bare(&sender)));
        meta.insert("human".into(), json!(if human { "yes" } else { "no" }));
        meta.insert("chat_id".into(), json!(chat));
        if let Some(id) = &event.event_id {
            meta.insert("message_id".into(), json!(id));
        }
        if let Some(to) = to {
            meta.insert("reacted_to".into(), json!(bare(to)));
        }
        meta.insert("reacted_to_id".into(), json!(reaction.event_id));
        if late || is_late(ts, cfg.late) {
            meta.insert("sent".into(), json!(sent_at(ts)));
        }
        meta.insert("kind".into(), json!(kind));
        if !self.passive {
            self.wake(&format!("{} {text}", bare(&sender)), meta)?;
            if let Some(id) = &event.event_id {
                let _ = self.receipts.0.send((room_id.to_string(), id.clone()));
            }
        }
        Ok(())
    }

    /// Who sent an event the bridge doesn't know (a full id, or none if it
    /// doesn't say), and the start of what it says if it is a message, as
    /// the homeserver has it. If it can't be had, that is said, and it is
    /// nothing: a reaction or reply to it is delivered without.
    async fn fetch_said(
        &self,
        client: &Client,
        room_id: &str,
        event_id: &str,
    ) -> Option<(String, String)> {
        let fetched = client.event(room_id, event_id).await.and_then(|v| {
            serde_json::from_value::<Event>(v).map_err(|e| Error::Other(e.to_string()))
        });
        let event = match fetched {
            Ok(event) => event,
            Err(e) => {
                log_err(format!(
                    "can't fetch {event_id} in {}, which was reacted or replied to: {e}",
                    self.room_name(room_id)
                ));
                return None;
            }
        };
        let sender = event.sender.clone().unwrap_or_default();
        let text = match Message::read(&event.content, &self.cfg.mark) {
            Ok(msg) if event.is("m.room.message") => said(&msg),
            _ => String::new(),
        };
        if !sender.is_empty() {
            self.st().record.remember(event_id, room_id, &sender, &text);
        }
        Some((sender, crate::format::start_of(&text, crate::format::QUOTE)))
    }

    /// How hard a line of `sender`'s holds its place in a full digest: a
    /// human's (the user's or a protected role's) never goes, a notifier's goes
    /// first, another's in between.
    fn keep(&self, sender: &str) -> Keep {
        if self.cfg.is_human(sender) {
            Keep::Kept
        } else if self.cfg.is_announce(sender) {
            Keep::Notice
        } else {
            Keep::Normal
        }
    }

    /// A message waits on an answer: if the session posts nothing in a while,
    /// a "busy" note is posted for it.
    /// One said in a thread is answered in it.
    fn expect_reply(self: &Arc<Self>, room_id: &str, thread: Option<&str>) {
        let mut st = self.st();
        if self.passive || self.cfg.ack <= 0 || !st.ack.due() {
            return;
        }
        let (bridge, room_id) = (self.clone(), room_id.to_string());
        let thread = thread.map(String::from);
        st.ack.started(tokio::spawn(async move {
            bridge.auto_ack(&room_id, thread).await
        }));
    }

    async fn auto_ack(&self, room_id: &str, thread: Option<String>) {
        tokio::time::sleep(Duration::from_secs(self.cfg.ack as u64)).await;
        let state = if crate::http::away() {
            "is not connected"
        } else {
            "is busy"
        };
        let text = format!(
            "[auto] {} {state}; your message is queued and it will answer when it can.",
            self.cfg.nick
        );
        let Some(client) = self.st().client.clone() else {
            return;
        };
        let relates = thread.as_deref().map(|root| self.in_thread_of(root, None));
        // Seen by the room's people, pushed to no session: not the sender's,
        // nor anyone else's.
        match client
            .send_auto(room_id, &text, "busy", relates.as_ref())
            .await
        {
            Ok(id) => {
                // Only a note that was posted stands in the way of the next.
                self.st().ack.posted();
                self.record_mine(room_id, &client.me, &text, &id, thread.as_deref());
            }
            Err(e) => log_err(format!("auto-ack failed: {e}")),
        }
    }

    /// Says that no session has been there for a while, or that one is there
    /// again: in the log, and to whom the config names.
    pub async fn say_away(&self, away: bool) {
        let nick = &self.cfg.nick;
        let text = if away {
            format!(
                "[auto] {nick}'s session is not connected: what is said to it waits until it is."
            )
        } else {
            format!("[auto] {nick}'s session is connected again.")
        };
        log_err(&text);
        if self.cfg.away_to.is_empty() {
            return;
        }
        let said = async {
            self.wait_ready().await?;
            let room = self.target_room(&self.cfg.away_to).await?;
            let client = self.client()?;
            client.send_auto(&room, &text, "away", None).await
        };
        if let Err(e) = said.await {
            log_err(format!("can't say that to {}: {e}", self.cfg.away_to));
        }
    }
}

/// A message of a thread as a line of what came before: its id's short form,
/// who said it, and the start of it.
fn thread_line(id: &str, by: &str, text: &str) -> String {
    let by = if by.is_empty() { "?" } else { bare(by) };
    format!(
        "{} <{by}> {}",
        short_id(id),
        crate::format::start_of(text, crate::format::QUOTE)
    )
}

/// Whether an event is one that is delivered: a message or a reaction.
pub(super) fn is_delivered(event: &Event) -> bool {
    event.is("m.room.message") || event.is("m.reaction")
}

/// What a message says, as it is shown without its media fetched.
fn said(msg: &Message) -> String {
    match msg.media() {
        Some(kind) => format!("[{kind}] {}", msg.body).trim().to_string(),
        None => msg.body.clone(),
    }
}

/// Where in a room's events its last `count` messages start.
fn last_messages(events: &[Result<Event, String>], count: usize) -> usize {
    let mut left = count;
    for (n, event) in events.iter().enumerate().rev() {
        if event.as_ref().is_ok_and(|e| e.is("m.room.message")) {
            if left == 0 {
                return n + 1;
            }
            left -= 1;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_messages_of_a_room() {
        let event = |kind: &str| {
            Event::read(&serde_json::value::to_raw_value(&json!({"type": kind})).unwrap())
        };
        let message = || event("m.room.message");
        let other = || event("m.room.member");
        let unread = || Err("unread".to_string());
        let events = [
            message(),
            other(),
            message(),
            unread(),
            message(),
            other(),
            other(),
            message(),
            other(),
        ];
        assert_eq!(last_messages(&events, 10), 0);
        assert_eq!(last_messages(&events, 4), 0);
        assert_eq!(last_messages(&events, 3), 1);
        assert_eq!(last_messages(&events, 2), 3);
        assert_eq!(last_messages(&events, 1), 5);
        assert_eq!(last_messages(&[], 10), 0);
    }
}
