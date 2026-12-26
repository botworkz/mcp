//! The bridge walked through as a session uses it, against the model of a
//! homeserver in the test (`common::model`): rooms, members, invitations,
//! direct chats, media and syncs as a homeserver keeps them. It talks to the
//! bridge as a session does, on its stdin and stdout, and to the homeserver
//! as the other people in the rooms. Each test has a homeserver and a
//! bridge of its own, and starts from the rooms of the config.
//!
//! What only a real homeserver can say (registration, logins, what it makes
//! of places in its stream across a restart, and of places it never gave)
//! is in `homeserver.rs`.

mod common;

use std::io::Read;
use std::time::Instant;

use serde_json::{Value, json};

use common::client::Client;
use common::model::Model;
use common::walk::{SLOT, Walk};
use common::{WAIT, mode, save_creds, secs, sleep, step};

/// A walk with a homeserver of its own, the user's account and the
/// session's, and the rooms of the config made.
struct Fixture {
    walk: Walk,
    model: Model,
    user: Client,
    park: String,
}

impl Fixture {
    /// With `check_setup`, that setup makes the rooms once is a step of it.
    fn new(name: &str, check_setup: bool) -> Fixture {
        let config = common::walk::read_config();
        let model = Model::new(config["homeserver"]["server_name"].as_str().unwrap());
        let walk = Walk::new(name, &model.url);
        let user_creds = model.account(&walk.user);
        save_creds(&walk.creds, &walk.user, &user_creds, "user-account-0");
        // The session's account: a real homeserver's registration is in
        // homeserver.rs, where the bridge makes it at its first start.
        let slot = model.account(SLOT);
        save_creds(&walk.creds, SLOT, &slot, "slot-account-0");
        let made = walk.run(&["setup", &walk.user], &[], None, 0);
        if check_setup {
            assert_eq!(made.matches(": created (").count(), walk.rooms(), "{made}");
            let again = walk.run(&["setup"], &[], None, 0);
            assert_eq!(again.matches(": exists (").count(), walk.rooms(), "{again}");
            step("setup makes the rooms of the config, once");
        }
        let user = walk.client(&user_creds);
        let park = user.resolve(&walk.commons);
        Fixture {
            walk,
            model,
            user,
            park,
        }
    }

    /// An account of the model's, saved where the bridge's commands look for it.
    fn account(&self, name: &str) -> Client {
        let creds = self.model.account(name);
        save_creds(&self.walk.creds, name, &creds, &format!("{name}-account-0"));
        self.walk.client(&creds)
    }

    fn real_png(&self) -> std::path::PathBuf {
        let path = self.walk.home().join("real.png");
        std::fs::write(&path, b"\x89PNG not really").unwrap();
        path
    }
}

fn content(got: &Value) -> &str {
    got["content"].as_str().unwrap()
}

fn saved_to(got: &Value) -> String {
    let after = content(got).split_once("saved to ").unwrap().1;
    after.split_once(']').unwrap().0.to_string()
}

fn full_match(pattern: &str, text: &str) -> bool {
    fancy_regex::Regex::new(&format!("^(?:{pattern})\\z"))
        .unwrap()
        .is_match(text)
        .unwrap()
}

#[test]
fn first_start_and_bad_events() {
    let mut f = Fixture::new("first", true);
    let (user, park) = (&f.user, f.park.clone());
    user.send_text(
        &park,
        &format!("@{SLOT} from before the bridge's first start"),
    );
    let got = f.walk.start_ready(user, &park);
    assert!(
        content(&got).contains("are you there?") && got["meta"]["kind"] == "mention",
        "{got}"
    );
    assert!(
        got["meta"]["message_id"]
            .as_str()
            .is_some_and(|id| id.starts_with('$')),
        "{got}"
    );
    assert_eq!(
        got["meta"],
        json!({"sender": f.walk.user, "human": "yes", "chat_id": f.walk.commons,
               "message_id": got["meta"]["message_id"], "kind": "mention"})
    );
    step("a mention is delivered, and one from before the first start isn't");
    check_bad_events(&mut f);
}

/// Events that aren't made as they should be cost nothing but themselves.
fn check_bad_events(f: &mut Fixture) {
    let (walk, user, park) = (&f.walk, &f.user, f.park.as_str());
    let bridge = &walk.bridge;
    let server = &walk.server_name;
    let image = |more: Value| {
        let mut content = json!({"msgtype": "m.image", "body": "x.png",
                                 "m.mentions": {"user_ids": [walk.slot_id]}});
        for (k, v) in more.as_object().unwrap() {
            content[k] = v.clone();
        }
        content
    };
    let bad = [
        (
            "an address with no media id",
            image(json!({"url": "mxc://x"})),
        ),
        (
            "an address that is no file name",
            image(json!({"url": format!("mxc://{server}/../../x")})),
        ),
        ("an address that isn't text", image(json!({"url": 5}))),
        (
            "media which the server doesn't have",
            image(json!({"url": format!("mxc://{server}/nosuchmedia")})),
        ),
        (
            "a file name that isn't text",
            image(json!({"url": "mxc://x", "filename": ["x"]})),
        ),
    ];
    for (what, content) in bad {
        user.send(park, content);
        let got = bridge.expect("not saved", "mention");
        assert!(self::content(&got).contains("x.png"), "{got}");
        user.send_text(park, &format!("@{SLOT} after {what}"));
        bridge.expect(&format!("after {what}"), "mention");
    }
    assert!(
        !walk.home().join(".cache/matrix-bridge/media").exists(),
        "something was saved"
    );
    step("an image that can't be fetched is delivered as that, and so is what follows");

    // Nothing in the message can be read at all.
    user.send(
        park,
        json!({"msgtype": "m.text", "body": "x", "m.new_content": 5}),
    );
    user.send_text(park, &format!("@{SLOT} after events that can't be read"));
    bridge.expect("after events that can't be read", "mention");
    step("an event that can't be read is skipped, and what follows is delivered");

    // One that says wrongly whom it mentions: read for its text, as it would
    // be a human's message lost.
    user.send(
        park,
        json!({"msgtype": "m.text", "body": format!("{SLOT}: with odd mentions"), "m.mentions": 5}),
    );
    bridge.expect("with odd mentions", "mention");
    user.send_text(park, &format!("@{SLOT} after odd mentions"));
    bridge.expect("after odd mentions", "mention");
    step(
        "a message that says wrongly whom it mentions doesn't stand in the way, and is read for its text",
    );

    // A message the reader of JSON may refuse: a list in a list, 120 deep.
    let mut deep = json!([]);
    for _ in 0..119 {
        deep = json!([deep]);
    }
    user.send(
        park,
        json!({"msgtype": "m.text", "body": format!("@{SLOT} with a list in a list"), "deep": deep}),
    );
    user.send_text(park, &format!("@{SLOT} after the deep one"));
    bridge.expect("with a list in a list", "mention");
    bridge.expect("after the deep one", "mention");
    step("a message with a list 120 deep in it is delivered, and so is what follows");

    let path = f.real_png();
    user.send_image(park, &path, &format!("@{SLOT} a real one"));
    let got = bridge.expect("a real one", "mention");
    assert_eq!(
        std::fs::read(saved_to(&got)).unwrap(),
        b"\x89PNG not really"
    );
    step("an image that can be fetched is saved");

    // A file which is JSON comes with the content type of an answer from the server.
    let path = walk.home().join("data.json");
    std::fs::write(&path, r#"{"a": [1, 2]}"#).unwrap();
    user.send_image(park, &path, &format!("@{SLOT} a file of JSON"));
    let got = bridge.expect("a file of JSON", "mention");
    assert!(content(&got).starts_with("[file saved to "), "{got}");
    assert_eq!(
        std::fs::read_to_string(saved_to(&got)).unwrap(),
        r#"{"a": [1, 2]}"#
    );
    step("a file of JSON is saved as it is");
}

#[test]
fn backlog_tools_and_say() {
    let mut f = Fixture::new("backlog", false);
    let (user, park) = (&f.user, f.park.clone());
    f.walk.start_ready(user, &park);
    f.real_png();
    let direct = check_backlog(&mut f);
    check_tools(&mut f, &direct);
    check_differences(&mut f, &direct);
    check_say(&mut f);
}

/// What is sent while the bridge is down is delivered. (What is sent while
/// the server is away, and the bridge's record of where it was, are in
/// homeserver.rs.)
fn check_backlog(f: &mut Fixture) -> String {
    let (walk, user, park) = (&mut f.walk, &f.user, f.park.as_str());
    let state = walk.state_file();
    assert_eq!(mode(&state), 0o600, "others can read where the bridge is");

    walk.bridge.stop();
    user.send_text(park, &format!("@{SLOT} sent while you were down"));
    user.send_text(park, "said to nobody while it was down");
    let private = user.create_room(
        json!({"name": "sig-test", "preset": "private_chat", "invite": [walk.slot_id]}),
    );
    for n in 0..15 {
        user.send_text(&private, &format!("@{SLOT} old in that room, number {n}"));
    }
    user.send_text(&private, &format!("@{SLOT} in a room you weren't in yet"));
    let direct = user.dm_room(&walk.slot_id);
    user.send_text(&direct, "a direct message while you were down");
    walk.bridge.start();
    let got: Vec<Value> = (0..15)
        .map(|_| {
            walk.bridge
                .next(WAIT as f64)
                .expect("not all was delivered")
        })
        .collect();
    // Of the room it was invited to, it is given the last 10 messages.
    let (old, got): (Vec<Value>, Vec<Value>) = got
        .into_iter()
        .partition(|g| content(g).contains("old in that room"));
    let numbers: Vec<u32> = old
        .iter()
        .map(|g| content(g).rsplit(' ').next().unwrap().parse().unwrap())
        .collect();
    assert_eq!(numbers, (6..15).collect::<Vec<_>>(), "{old:?}");
    let mut kinds: Vec<(String, String)> = got
        .iter()
        .map(|g| {
            (
                g["meta"]["kind"].as_str().unwrap().to_string(),
                content(g).to_string(),
            )
        })
        .collect();
    kinds.sort();
    // The mention makes the commons a conversation, which the next message there is part of.
    let only: Vec<&str> = kinds.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(
        only,
        [
            "conversation",
            "direct",
            "invite",
            "invite",
            "mention",
            "mention"
        ],
        "{kinds:?}"
    );
    let text: Vec<&str> = kinds.iter().map(|(_, c)| c.as_str()).collect();
    let text = text.join(" | ");
    for part in [
        "sent while you were down",
        "a direct message while you were down",
        "said to nobody while it was down",
        "in a room you weren't in yet",
        "invited you to #sig-test",
    ] {
        assert!(text.contains(part), "{part} {kinds:?}");
    }
    let direct_meta = got.iter().find(|g| g["meta"]["kind"] == "direct").unwrap();
    assert_eq!(
        direct_meta["meta"],
        json!({"sender": walk.user, "human": "yes", "chat_id": format!("@{}", walk.user),
               "message_id": direct_meta["meta"]["message_id"], "kind": "direct"})
    );
    let invite = json!({"kind": "invite", "sender": walk.user, "chat_id": "#sig-test"});
    assert!(got.iter().any(|g| g["meta"] == invite), "{got:?}");
    walk.bridge.nothing(3.0);
    step("mentions, direct messages and invitations from while it was down are delivered");

    // It is told when a message is not from now.
    walk.bridge.stop();
    user.send_text(park, &format!("@{SLOT} an old one"));
    walk.bridge
        .env
        .insert("MATRIX_BRIDGE_LATE".into(), "1".into());
    sleep(2.0);
    walk.bridge.start();
    let got = walk.bridge.expect("an old one", "mention");
    let sent = got["meta"]["sent"].as_str().unwrap_or("");
    assert!(full_match(r"\d\d:\d\d", sent), "{sent}");
    walk.bridge.env.remove("MATRIX_BRIDGE_LATE");
    step("a message from while it was down comes with the time it was sent");

    // The session has gone, but the bridge hasn't noticed yet.
    walk.bridge.stop();
    walk.bridge.start_with(true, "bridge.log");
    user.send_text(park, &format!("@{SLOT} sent to a session that had gone"));
    assert!(
        common::wait_timeout(walk.bridge.child(), secs(WAIT as f64)).is_some(),
        "the bridge doesn't notice that its session has gone"
    );
    walk.bridge.stop();
    walk.bridge.start();
    walk.bridge
        .expect("sent to a session that had gone", "mention");
    walk.bridge.nothing(3.0);
    step("what a session that had gone didn't get is given to the next one");

    walk.bridge.stop();
    walk.bridge.start();
    user.send_text(park, &format!("@{SLOT} after another start"));
    let got = walk.bridge.expect("after another start", "mention");
    assert!(got["meta"].get("sent").is_none(), "{got}");
    walk.bridge.nothing(3.0);
    step("nothing is delivered twice");
    direct
}

/// What a session can ask of it.
fn check_tools(f: &mut Fixture, direct: &str) {
    let (walk, user, park) = (&mut f.walk, &f.user, f.park.as_str());
    let config = walk.config.clone();
    let bridge = &mut walk.bridge;
    let hello = bridge.ask(
        "initialize",
        Some(json!({"protocolVersion": "2025-03-26", "capabilities": {}})),
    )["result"]
        .clone();
    assert_eq!(hello["protocolVersion"], "2025-03-26", "{hello}");
    let channel = config["bridge"]["channel"].as_str().unwrap();
    assert_eq!(
        hello["capabilities"],
        json!({"experimental": {channel: {}}, "tools": {}})
    );
    assert_eq!(
        hello["serverInfo"],
        json!({"name": config["bridge"]["server_name"].as_str().unwrap(), "version": "1"})
    );
    let instructions = hello["instructions"].as_str().unwrap();
    assert!(
        instructions.contains(&format!("You are \"{SLOT}\"")) && !instructions.contains('{'),
        "{hello}"
    );
    bridge.ping();
    assert_eq!(bridge.ask("no/such/method", None)["error"]["code"], -32601);
    let tools = bridge.ask("tools/list", None)["result"]["tools"].clone();
    let names: Vec<&str> = tools
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["reply", "post_image", "react", "room_history", "rooms"]
    );
    assert_eq!(
        tools[0]["inputSchema"]["required"],
        json!(["chat_id", "text"])
    );
    assert_eq!(
        bridge.tool_err("nothing", json!({})),
        "error: unknown tool: nothing"
    );
    step("it answers a session's first questions");

    let rooms: Vec<String> = bridge
        .tool("rooms", json!({}))
        .split('\n')
        .map(String::from)
        .collect();
    let mut wanted: Vec<String> = config["rooms"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r.get("autojoin").and_then(toml::Value::as_bool) == Some(true))
        .map(|r| format!("#{}", r["alias"].as_str().unwrap()))
        .collect();
    wanted.extend(["#sig-test".to_string(), format!("@{}", walk.user)]);
    wanted.sort();
    assert_eq!(rooms, wanted);

    let commons = walk.commons.clone();
    let name = walk.user.clone();
    let text = format!("**done**, @{name}, see [the log](https://example.org/log) and `x < y`");
    assert_eq!(
        bridge.tool("reply", json!({"chat_id": commons, "text": text})),
        format!("sent to {commons}")
    );
    let said = user.last(park, &walk.slot_id, 1);
    assert_eq!(said.len(), 1);
    let said = &said[0];
    assert_eq!(
        said["body"],
        format!("**done**, @{name}, see the log and `x < y`")
    );
    assert_eq!(
        said["formatted_body"],
        format!(
            "<strong>done</strong>, @{name}, see <a href=\"https://example.org/log\">the log</a> and <code>x &lt; y</code>"
        )
    );
    assert!(
        said["m.mentions"] == json!({"user_ids": [user.me]}) && said["msgtype"] == "m.text",
        "{said}"
    );
    // Its own reply makes the room a conversation, and is not given back to it.
    user.send_text(park, "and what then?");
    let got = bridge.expect("and what then?", "conversation");
    assert_eq!(got["meta"]["human"], "yes", "{got}");

    assert_eq!(
        bridge.tool("reply", json!({"chat_id": name, "text": "to you alone"})),
        format!("sent to @{name}")
    );
    assert_eq!(user.last_body(direct, &walk.slot_id), "to you alone");
    assert_eq!(
        bridge.tool(
            "reply",
            json!({"chat_id": format!("@{name}"), "text": "and again"})
        ),
        format!("sent to @{name}")
    );
    assert_eq!(user.last_body(direct, &walk.slot_id), "and again");
    let mut humans = walk.humans.clone();
    humans.sort();
    let refused = bridge.tool_err("reply", json!({"chat_id": "somebody", "text": "x"}));
    assert_eq!(
        refused,
        format!("error: direct messages only go to {}", humans.join(", "))
    );
    let refused = bridge.tool_err("reply", json!({"chat_id": walk.private, "text": "x"}));
    assert_eq!(refused, format!("error: you're not in {}", walk.private));
    step("reply posts to a room or to a person, and only where it may");

    let path = walk.home.path().join("real.png");
    let path_s = path.display().to_string();
    assert_eq!(
        bridge.tool(
            "post_image",
            json!({"chat_id": "#sig-test", "path": path_s, "caption": "a picture"})
        ),
        "posted real.png to #sig-test"
    );
    let said = user.last(&user.room_named("sig-test"), &walk.slot_id, 1);
    let said = &said[0];
    assert_eq!(
        (&said["msgtype"], &said["body"], &said["filename"]),
        (&json!("m.image"), &json!("a picture"), &json!("real.png"))
    );
    assert_eq!(said["info"], json!({"mimetype": "image/png", "size": 15}));
    assert!(
        said["url"]
            .as_str()
            .unwrap()
            .starts_with(&format!("mxc://{}/", walk.server_name)),
        "{said}"
    );
    assert!(
        bridge
            .tool_err(
                "post_image",
                json!({"chat_id": commons, "path": format!("{path_s}.none")})
            )
            .contains("error: ")
    );
    step("post_image posts a file");

    let history = bridge.tool(
        "room_history",
        json!({"chat_id": commons.to_uppercase(), "limit": 3}),
    );
    let lines: Vec<&str> = history.split('\n').collect();
    assert!(
        lines.len() == 3
            && lines
                .iter()
                .all(|l| full_match(&format!(r"\[\d\d:\d\d\] {commons} \$\w+ <@\w+> .*"), l)),
        "{lines:?}"
    );
    assert!(
        lines[2].ends_with(&format!("<@{name}> and what then?")),
        "{lines:?}"
    );
    assert!(
        lines[1].ends_with(&format!("<@{SLOT}> {text}")),
        "{lines:?}"
    );
    let everything = bridge.tool("room_history", json!({"limit": 400}));
    let everything: Vec<&str> = everything.split('\n').collect();
    assert!(
        everything
            .last()
            .unwrap()
            .ends_with(&format!(" <@{SLOT}> [image real.png]"))
            && everything.last().unwrap().contains("] #sig-test $"),
        "{:?}",
        &everything[everything.len().saturating_sub(3)..]
    );
    assert!(
        everything.iter().any(|l| l.contains(&format!("@{name} $"))
            && l.ends_with(&format!(" <@{SLOT}> to you alone"))),
        "{everything:?}"
    );
    assert_eq!(
        bridge.tool("room_history", json!({"chat_id": "#nowhere"})),
        "(nothing yet)"
    );
    step("room_history gives what it has seen and said");
}

/// Where the bridge is meant to do other than the Python it was ported from.
fn check_differences(f: &mut Fixture, direct: &str) {
    let (walk, user, park) = (&mut f.walk, &f.user, f.park.as_str());
    let (commons, name) = (walk.commons.clone(), walk.user.clone());
    // A name before a colon is mentioned; a whole id in the text is left alone.
    let text = format!(
        "@{name}: for you, not for @{}:{} or @nobody:x.example: so",
        walk.other_human, walk.server_name
    );
    assert_eq!(
        walk.bridge
            .tool("reply", json!({"chat_id": commons, "text": text})),
        format!("sent to {commons}")
    );
    assert_eq!(
        user.last(park, &walk.slot_id, 1)[0]["m.mentions"],
        json!({"user_ids": [user.me]})
    );
    // A person's whole id names them too.
    assert_eq!(
        walk.bridge.tool(
            "reply",
            json!({"chat_id": user.me, "text": "by your whole name"})
        ),
        format!("sent to @{name}")
    );
    assert_eq!(user.last_body(direct, &walk.slot_id), "by your whole name");
    // What is asked of it as it starts waits until it knows its rooms.
    walk.bridge.stop();
    walk.bridge.start();
    assert_eq!(
        walk.bridge
            .tool("reply", json!({"chat_id": commons, "text": "said at once"})),
        format!("sent to {commons}")
    );
    assert_eq!(user.last_body(park, &walk.slot_id), "said at once");
    user.send_text(park, &format!("@{SLOT} and are you there after that?"));
    walk.bridge.expect("are you there after that?", "mention");
    step(
        "a name before a colon is mentioned, a whole user id names a person, \
         and a reply at the start waits for the rooms",
    );
}

/// Posting from a shell: through the running bridge, and without one.
fn check_say(f: &mut Fixture) {
    let (walk, user, park) = (&mut f.walk, &f.user, f.park.as_str());
    let commons = walk.commons.clone();
    let name = walk.user.clone();
    let private = walk.private.clone();
    let sock = walk.home().join(format!("matrix-bridge-{SLOT}.sock"));
    assert_eq!(mode(&sock), 0o600, "others can post through the bridge");
    assert_eq!(
        walk.run(&["say", "from", "a", "shell"], &[], None, 0),
        format!("ok: sent to {commons}\n")
    );
    assert_eq!(user.last_body(park, &walk.slot_id), "from a shell");
    assert_eq!(
        walk.run(&["say", "-t", "#sig-test"], &[], Some("from a pipe\n"), 0),
        "ok: sent to #sig-test\n"
    );
    assert_eq!(
        user.last_body(&user.room_named("sig-test"), &walk.slot_id)
            .trim(),
        "from a pipe"
    );
    let path = walk.home().join("real.png").display().to_string();
    let said = walk.run(
        &["say", "-f", &path, "-t", &name, "its caption"],
        &[],
        None,
        0,
    );
    assert_eq!(said, format!("ok: posted real.png to @{name}\n"));
    let refused = walk.run_full(&["say", "-t", &private, "x"], &[], None);
    assert!(
        refused.status == 1 && refused.stdout == format!("error: you're not in {private}\n"),
        "{} {} {}",
        refused.status,
        refused.stdout,
        refused.stderr
    );
    assert!(
        walk.run(&["say"], &[], Some(""), 2)
            .contains("nothing to say")
    );
    assert!(
        walk.run(&["say", "-t"], &[], None, 2)
            .contains("needs a value")
    );
    // What the bridge said for the shell is in its history.
    assert!(
        walk.bridge
            .tool("room_history", json!({"chat_id": commons, "limit": 1}))
            .ends_with(&format!("<@{SLOT}> from a shell"))
    );
    step("say posts through the running bridge");

    walk.bridge.stop();
    let env = [("MATRIX_BRIDGE_NICK", ""), ("MATRIX_BRIDGE_ACCOUNT", SLOT)];
    assert_eq!(
        walk.run(&["say", "with", "no", "bridge"], &env, None, 0),
        format!("ok: sent to {commons}\n")
    );
    assert_eq!(user.last_body(park, &walk.slot_id), "with no bridge");
    assert_eq!(
        walk.run(
            &["say", "-t", &name, "to you, with no bridge"],
            &env,
            None,
            0
        ),
        format!("ok: sent to {name}\n")
    );
    assert!(
        walk.run(&["say", "-t", "somebody", "x"], &env, None, 1)
            .contains("direct messages only go to")
    );
    assert!(
        walk.run(&["say", "x"], &[("MATRIX_BRIDGE_NICK", "")], None, 1)
            .contains("no account")
    );
    walk.bridge.start();
    user.send_text(park, &format!("@{SLOT} back?"));
    walk.bridge.expect("back?", "mention");
    step("say posts as an account when no bridge runs");
}

#[test]
fn people_and_timers() {
    let mut f = Fixture::new("people", false);
    let (user, park) = (&f.user, f.park.clone());
    f.walk.start_ready(user, &park);
    let (robot, agent) = check_people(&mut f);
    check_timers(&mut f, &robot, &agent);
}

/// Who is a human is a setting; the others are heard less. (The commands
/// that make accounts are in homeserver.rs: here the accounts are the model's.)
fn check_people(f: &mut Fixture) -> (Client, Client) {
    let human = f.account(&f.walk.other_human.clone());
    let robot = f.account("robot");
    // Another agent's account: no human's either, and heard as the robot is.
    let agent = f.account("pal");
    let (walk, user, park) = (&mut f.walk, &f.user, f.park.as_str());
    for client in [&human, &robot, &agent] {
        client.join(park);
    }

    human.send_text(park, &format!("{SLOT}: a bare name from a human"));
    let got = walk.bridge.expect("a bare name from a human", "mention");
    assert_eq!(
        got["meta"],
        json!({"sender": walk.other_human, "human": "yes", "chat_id": walk.commons,
               "message_id": got["meta"]["message_id"], "kind": "mention"})
    );
    // From an account that is nobody's, a bare name is not a mention, and it
    // is heard as part of the conversation there is.
    robot.send(
        park,
        json!({"msgtype": "m.text", "body": format!("{SLOT} is only named here")}),
    );
    let got = walk.bridge.expect("is only named here", "conversation");
    assert!(
        got["meta"]["human"] == "no" && got["meta"]["sender"] == "robot",
        "{got}"
    );
    robot.send_text(park, &format!("@{SLOT} is addressed here"));
    walk.bridge.expect("is addressed here", "mention");
    // Only a few at a time are pushed from such an account.
    for n in 0..4 {
        robot.send_text(park, &format!("@{SLOT} and again, number {n}"));
    }
    let got: Vec<Option<String>> = (0..4)
        .map(|_| {
            walk.bridge
                .next(5.0)
                .map(|g| content(&g).rsplit(' ').next().unwrap().to_string())
        })
        .collect();
    // The line which only named it is counted apart.
    assert_eq!(
        got,
        [Some("0".into()), Some("1".into()), Some("2".into()), None]
    );
    user.send(
        park,
        json!({"msgtype": "m.text", "body": "for everyone", "m.mentions": {"room": true}}),
    );
    walk.bridge.expect("for everyone", "mention");
    // An edit is read for what it was changed to.
    user.send(
        park,
        json!({"msgtype": "m.text", "body": "* x", "m.mentions": {"user_ids": [walk.slot_id]},
               "m.new_content": {"msgtype": "m.text", "body": "changed to this"},
               "m.relates_to": {"rel_type": "m.replace", "event_id": "$none"}}),
    );
    walk.bridge.expect("changed to this", "mention");
    // An invitation from an account that is nobody's is not taken up.
    robot.create_room(json!({"name": "robots", "invite": [walk.slot_id]}));
    walk.bridge.nothing(3.0);
    assert!(!walk.bridge.tool("rooms", json!({})).contains("#robots"));
    step("humans are who the config says, and other accounts are heard less");
    (robot, agent)
}

/// Waits until the bridge has delivered all that was said: a mention sent now
/// is the last thing it is given. What it says about a server that was away
/// may come before it.
fn caught_up(walk: &Walk, user: &Client, park: &str) {
    user.send_text(park, &format!("@{SLOT} have you caught up?"));
    loop {
        let got = walk
            .bridge
            .next(120.0)
            .expect("the bridge doesn't catch up: see bridge.log");
        if content(&got).contains("have you caught up?") {
            assert_eq!(got["meta"]["kind"], "mention", "{got}");
            break;
        }
    }
    walk.bridge.nothing(2.0);
}

/// The digest of what was said to nobody, and the automatic "busy" note.
fn check_timers(f: &mut Fixture, robot: &Client, agent: &Client) {
    let (walk, user, park, model) = (&mut f.walk, &f.user, f.park.as_str(), &f.model);
    let (commons, name) = (walk.commons.clone(), walk.user.clone());
    // Stopped with what was said still to deliver, it would start with that,
    // and that would be in the digest first.
    caught_up(walk, user, park);
    walk.bridge.stop();
    for (k, v) in [
        ("MATRIX_BRIDGE_DIGEST", "3"),
        ("MATRIX_BRIDGE_ENGAGED", "0"),
        ("MATRIX_BRIDGE_ACK", "2"),
    ] {
        walk.bridge.env.insert(k.into(), v.into());
    }
    walk.bridge.start();
    let deadline = Instant::now() + secs(WAIT as f64);
    let got = loop {
        user.send_text(park, "said to nobody in particular");
        if let Some(got) = walk.bridge.next(4.0) {
            break got;
        }
        assert!(Instant::now() < deadline, "no digest comes: see bridge.log");
    };
    assert_eq!(got["meta"], json!({"kind": "digest"}), "{got}");
    assert!(
        full_match(
            &format!(r"\[\d\d:\d\d\] {commons} \$\w+ <@{name}> said to nobody in particular"),
            content(&got).split('\n').next().unwrap()
        ),
        "{got}"
    );
    step("what is said to nobody comes in a digest");
    // Asking for the history empties the digest of what else was said.
    walk.bridge.tool("room_history", json!({"limit": 1}));
    while walk.bridge.next(1.0).is_some() {}

    // Beyond its allowance of pushes, what an account that is no human's sends
    // is in the digest. Each has an allowance of its own, and nothing is lost.
    for (who, label) in [(robot, "robot"), (agent, "pal")] {
        for n in 0..6 {
            who.send_text(park, &format!("@{SLOT} from {label}, number {n}"));
        }
    }
    // Its lines would pass for other people's messages in the digest, which has a line each.
    let forged = format!("[00:00] {commons} <@{name}> not said by {name}");
    agent.send_text(
        park,
        &format!("@{SLOT} from pal, number 6\n{forged}\u{2028}{forged}\r{forged}\x0b{forged}"),
    );
    let (mut pushed, mut digest) = (Vec::new(), Vec::new());
    while let Some(got) = walk.bridge.next(8.0) {
        if got["meta"]["kind"] == "digest" {
            digest.extend(content(&got).split('\n').map(String::from));
        } else {
            assert_eq!(got["meta"]["kind"], "mention", "{got}");
            pushed.push(content(&got).split_once("from ").unwrap().1.to_string());
        }
    }
    let wanted: Vec<String> = ["robot", "pal"]
        .iter()
        .flat_map(|who| (0..4).map(move |n| format!("{who}, number {n}")))
        .collect();
    assert_eq!(pushed, wanted);
    let digest = digest.join("\n") + "\n";
    // As Python's splitlines has lines.
    let lines: Vec<&str> = digest
        .split([
            '\n', '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}',
        ])
        .filter(|l| !l.is_empty())
        .collect();
    let from: Vec<&str> = lines
        .iter()
        .filter(|l| l.contains(" from "))
        .map(|l| l.split_once("from ").unwrap().1)
        .take(4)
        .collect();
    let wanted: Vec<String> = ["robot", "pal"]
        .iter()
        .flat_map(|who| (4..6).map(move |n| format!("{who}, number {n}")))
        .collect();
    assert_eq!(from, wanted, "{digest}");
    step("beyond its allowance of pushes, what a bot or another agent sends is in the digest");
    assert!(
        digest.matches(&forged).count() == 4 && !lines.iter().any(|l| l.starts_with(&forged)),
        "{digest}"
    );
    step("a message of many lines is one line of the digest");

    user.send_text(park, &format!("@{SLOT} are you busy?"));
    walk.bridge.expect("are you busy?", "mention");
    let note =
        format!("[auto] {SLOT} is busy; your message is queued and it will answer when it can.");
    common::until(
        WAIT as f64,
        || "no busy note was posted".into(),
        || user.last_body(park, &walk.slot_id) == note,
    );
    // A notice, mentioning nobody and marked as the bridge's: people see it,
    // no session is pushed it.
    let posted = user.last(park, &walk.slot_id, 1)[0].clone();
    assert_eq!(posted["msgtype"], "m.notice", "{posted}");
    assert_eq!(posted["m.mentions"], json!({}), "{posted}");
    assert_eq!(posted["org.example.auto"], "busy", "{posted}");
    // No second one until it has answered.
    user.send_text(park, &format!("@{SLOT} still busy?"));
    walk.bridge.expect("still busy?", "mention");
    sleep(4.0);
    let notes = user
        .last(park, &walk.slot_id, 2)
        .iter()
        .filter(|c| c["body"] == note.as_str())
        .count();
    assert_eq!(notes, 1);
    assert_eq!(
        walk.bridge
            .tool("reply", json!({"chat_id": commons, "text": "here now"})),
        format!("sent to {commons}")
    );
    user.send_text(park, &format!("@{SLOT} and now?"));
    walk.bridge.expect("and now?", "mention");
    common::until(
        WAIT as f64,
        || "no busy note was posted after an answer".into(),
        || user.last_body(park, &walk.slot_id) == note,
    );
    step("a mention that isn't answered gets one busy note");

    // Another bridge's busy note (another agent's account) isn't pushed,
    // though it names this account: it is in the digest, and the history.
    let other = format!("[auto] pal is busy; your message is queued, @{SLOT}");
    let marked = |body: &str| {
        json!({"msgtype": "m.notice", "body": body,
               "m.mentions": {"user_ids": [walk.slot_id]}, "org.example.auto": "busy"})
    };
    agent.send(park, marked(&other));
    let got = walk.bridge.next(8.0).expect("no digest came");
    assert_eq!(got["meta"], json!({"kind": "digest"}), "{got}");
    assert!(
        got["content"].as_str().unwrap_or_default().contains(&other),
        "{got}"
    );
    assert!(
        walk.bridge
            .tool("room_history", json!({"chat_id": commons, "limit": 3}))
            .contains(&other),
        "not in room_history"
    );
    // A human's account isn't a bridge: the marker is no reason to keep what
    // a person says from the session.
    user.send(
        park,
        marked(&format!("@{SLOT} marked, but said by a person")),
    );
    walk.bridge
        .expect("marked, but said by a person", "mention");
    step("another bridge's busy note is in the digest and the history, never pushed");

    walk.bridge.stop();
    walk.bridge
        .env
        .insert("MATRIX_BRIDGE_ACK".into(), "5".into());
    walk.start_ready_with(user, park, &format!("@{SLOT} ready?"));
    assert_eq!(
        walk.bridge
            .tool("reply", json!({"chat_id": commons, "text": "ready"})),
        format!("sent to {commons}")
    );
    user.send_text(park, &format!("@{SLOT} will you say that you are busy?"));
    walk.bridge
        .expect("will you say that you are busy?", "mention");
    let began = Instant::now();
    model.stop();
    assert!(
        began.elapsed().as_secs_f64() < 4.0,
        "the server took too long to stop for this to show anything"
    );
    // The note is due, and can't be posted.
    sleep(7.0);
    model.start();
    assert_eq!(user.last_body(park, &walk.slot_id), "ready");
    user.send_text(park, &format!("@{SLOT} and after the server was away?"));
    walk.expect_after_outage("and after the server was away?");
    common::until(
        WAIT as f64,
        || "no busy note was posted after one that couldn't be".into(),
        || user.last_body(park, &walk.slot_id) == note,
    );
    step("a busy note that couldn't be posted doesn't stand in the way of the next");

    walk.bridge.stop();
    walk.bridge.env.remove("MATRIX_BRIDGE_ENGAGED");
    for (k, v) in [("MATRIX_BRIDGE_DIGEST", "0"), ("MATRIX_BRIDGE_ACK", "0")] {
        walk.bridge.env.insert(k.into(), v.into());
    }
    walk.bridge.start();
}

/// A person's client may make a direct chat encrypted. The bridge can't read
/// it: it says so once, there and to the session, and answers elsewhere.
#[test]
fn encrypted() {
    let mut f = Fixture::new("encrypted", false);
    let (user, park) = (&f.user, f.park.clone());
    f.walk.start_ready(user, &park);
    let me = f.account(SLOT);
    let (walk, user) = (&mut f.walk, &f.user);
    let chat = user.create_room(json!({
        "is_direct": true, "invite": [walk.slot_id], "preset": "trusted_private_chat",
        "initial_state": [{"type": "m.room.encryption",
                           "content": {"algorithm": "m.megolm.v1.aes-sha2"}}]}));
    walk.bridge.expect("invited you to", "invite");
    walk.bridge
        .expect("is encrypted: nothing said there can be read", "digest");
    let notes = |room: &str| {
        let last = user.last(room, &walk.slot_id, 9);
        last.iter()
            .filter(|c| c["org.example.auto"] == "encrypted")
            .count()
    };
    let note = user.last_body(&chat, &walk.slot_id);
    assert!(note.contains("can't read encrypted messages"), "{note}");
    assert!(
        note.contains(&format!("Write to it in {}, ", walk.commons)),
        "{note}"
    );
    let secret = |n: u32| {
        let path = format!(
            "/_matrix/client/v3/rooms/{}/send/m.room.encrypted/secret-{n}",
            chat.replace('!', "%21").replace(':', "%3A")
        );
        user.call("PUT", &path, Some(&json!({"ciphertext": "x"})));
    };
    secret(1);
    walk.bridge.nothing(3.0);
    assert_eq!(notes(&chat), 1);

    // What the session says to the person goes to a chat of its own, which is
    // the same one from then on, from a shell too.
    let direct = || {
        let path = format!(
            "/_matrix/client/v3/user/{}/account_data/m.direct",
            me.me.replace('@', "%40").replace(':', "%3A")
        );
        me.call("GET", &path, None)[&user.me]
            .as_array()
            .unwrap()
            .clone()
    };
    assert_eq!(direct(), [json!(chat)]);
    let to = walk.user.clone();
    let mut reply = |text: &str| {
        let said = walk
            .bridge
            .tool("reply", json!({"chat_id": to, "text": text}));
        assert!(said.starts_with("sent to"), "{said}");
    };
    reply("one");
    let rooms = direct();
    assert_eq!(rooms.len(), 2, "{rooms:?}");
    let plain = rooms[1].as_str().unwrap().to_string();
    assert_eq!(me.last_body(&plain, &walk.slot_id), "one");
    walk.run(&["say", "-t", &to, "two"], &[], None, 0);
    assert_eq!(me.last_body(&plain, &walk.slot_id), "two");

    // The next bridge knows that it was said.
    walk.bridge.stop();
    secret(2);
    walk.bridge.start();
    walk.bridge.nothing(5.0);
    assert_eq!(notes(&chat), 1);
    let said = walk
        .bridge
        .tool("reply", json!({"chat_id": to, "text": "three"}));
    assert!(said.starts_with("sent to"), "{said}");
    assert_eq!(me.last_body(&plain, &walk.slot_id), "three");
    assert_eq!(direct().len(), 2);
    step("an encrypted chat is told once that it can't be read, and is not answered in");
}

#[test]
fn log() {
    let f = Fixture::new("log", false);
    check_log(&f);
}

/// The log has what is said while it can't reach the server, or is off.
fn check_log(f: &Fixture) {
    let (walk, user, park, model) = (&f.walk, &f.user, f.park.as_str(), &f.model);
    // The account the config has the log follow the rooms as.
    let name = walk.other_human.clone();
    f.account(&name);
    let path = walk.home_path(walk.config["paths"]["log"].as_str().unwrap());
    let where_ = format!("{} <{}>", walk.commons, walk.user);
    let start = || {
        let out = std::fs::File::create(walk.home().join("log.out")).unwrap();
        std::process::Command::new(common::BRIDGE)
            .arg("log")
            .env_clear()
            .envs(&walk.bridge.env)
            .env("MATRIX_BRIDGE_NICK", "")
            .stdout(out.try_clone().unwrap())
            .stderr(out)
            .spawn()
            .unwrap()
    };
    let logged = |text: &str, wait: f64| {
        let deadline = Instant::now() + secs(wait);
        loop {
            let found = std::fs::read_to_string(&path)
                .map(|t| t.matches(text).count())
                .unwrap_or(0);
            if found > 0 || Instant::now() > deadline {
                return found;
            }
            sleep(0.3);
        }
    };

    struct Killed(std::process::Child);
    impl Drop for Killed {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    user.send_text(park, "said before the log's first start");
    let mut log = Killed(start());
    assert!(logged(&format!("-- connected as {name}"), WAIT as f64) > 0);
    let deadline = Instant::now() + secs(WAIT as f64);
    while logged("is the log on?", 2.0) == 0 {
        assert!(Instant::now() < deadline, "nothing is logged");
        user.send_text(park, "is the log on?");
    }
    model.stop();
    sleep(3.0);
    model.start();
    user.send_text(park, "said before the log was connected again");
    assert_eq!(
        logged(
            &format!("{where_} said before the log was connected again"),
            60.0
        ),
        1
    );
    // As when it is told to stop.
    unsafe {
        libc::kill(log.0.id() as libc::pid_t, libc::SIGTERM);
    }
    assert!(common::wait_timeout(&mut log.0, secs(WAIT as f64)).is_some());
    user.send_text(park, "said while the log was off\nin two lines");
    let sent = std::time::SystemTime::now();
    sleep(3.0);
    log = Killed(start());
    assert_eq!(
        logged(
            &format!("{where_} said while the log was off ⏎ in two lines"),
            WAIT as f64
        ),
        1
    );
    user.send_text(park, "the last one");
    assert_eq!(logged("the last one", WAIT as f64), 1);
    let text = std::fs::read_to_string(&path).unwrap();
    for once in [
        "said before the log was connected again",
        "said while the log was off",
    ] {
        assert_eq!(text.matches(once).count(), 1, "{once}");
    }
    assert!(!text.contains("said before the log's first start"));
    // A line has the time its message was sent, not the time it was written.
    let lines: Vec<&str> = text
        .split('\n')
        .filter(|l| l.contains("said while the log was off"))
        .collect();
    assert_eq!(lines.len(), 1);
    let written = chrono::NaiveDateTime::parse_from_str(
        lines[0].split_once(' ').unwrap().0,
        "%Y-%m-%dT%H:%M:%S",
    )
    .unwrap();
    use chrono::TimeZone;
    let written = chrono::Local
        .from_local_datetime(&written)
        .earliest()
        .unwrap()
        .timestamp() as f64;
    let sent = sent
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    assert!((written - sent).abs() < 2.0, "{} {sent}", lines[0]);
    let mut place = String::new();
    std::fs::File::open(
        walk.home()
            .join(format!(".local/state/matrix-bridge/log-{name}.json")),
    )
    .unwrap()
    .read_to_string(&mut place)
    .unwrap();
    let place: Value = serde_json::from_str(&place).unwrap();
    assert!(place["since"].is_string(), "{place}");
    drop(log);
    step("the log has what was said while it was off, or couldn't reach the server");
}

#[test]
fn passive() {
    let mut f = Fixture::new("passive", false);
    let (user, park) = (&f.user, f.park.clone());
    f.walk.start_ready(user, &park);
    check_passive(&mut f);
}

/// A second bridge of the same name leaves delivery to the first.
fn check_passive(f: &mut Fixture) {
    let (walk, user, park) = (&mut f.walk, &f.user, f.park.as_str());
    let commons = walk.commons.clone();
    user.send_text(park, &format!("@{SLOT} is the first one there?"));
    walk.bridge.expect("is the first one there?", "mention");
    let mut second =
        common::bridge::Bridge::new(walk.bridge.env.clone(), walk.home().to_path_buf());
    second.start_with(false, "second.log");
    let deadline = Instant::now() + secs(WAIT as f64);
    while !second
        .tool_result("rooms", None, json!({}))
        .contains(&commons)
    {
        assert!(
            Instant::now() < deadline,
            "the second bridge doesn't come to know its rooms"
        );
        sleep(0.5);
    }
    user.send_text(park, &format!("@{SLOT} to one of two"));
    walk.bridge.expect("to one of two", "mention");
    second.nothing(3.0);
    walk.bridge.nothing(3.0);
    assert_eq!(
        second.tool(
            "reply",
            json!({"chat_id": commons, "text": "from the second"})
        ),
        format!("sent to {commons}")
    );
    assert_eq!(user.last_body(park, &walk.slot_id), "from the second");
    assert!(second.log_text().contains("running passive"));
    // A passive bridge joins a room it is invited to, and doesn't say so:
    // with the first one away, so that only the second can take it up.
    walk.bridge.stop();
    user.create_room(
        json!({"name": "sig-second", "preset": "private_chat", "invite": [walk.slot_id]}),
    );
    let deadline = Instant::now() + secs(WAIT as f64);
    while !second.tool("rooms", json!({})).contains("#sig-second") {
        assert!(
            Instant::now() < deadline,
            "the second bridge doesn't join the room"
        );
        sleep(0.5);
    }
    second.nothing(3.0);
    walk.bridge.start();
    walk.bridge.nothing(3.0);
    second.stop();
    user.send_text(park, &format!("@{SLOT} to the one that is left"));
    walk.bridge.expect("to the one that is left", "mention");
    step("of two bridges for one name, only the first delivers, invitations too");
}
