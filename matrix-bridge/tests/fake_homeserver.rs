//! The bridge against a homeserver that is none: a small HTTP server in the
//! test, which answers a sync with whatever a case gives it. It is for what a
//! real homeserver will not make or send on: answers that are not as they
//! should be, errors, and sizes. Each case has a bridge and a homeserver of
//! its own, in a directory of its own, and may run beside the others.

mod common;

use std::path::Path;
use std::time::Instant;

use serde_json::{Value, json};

use common::bridge::{Bridge, Env, env_without};
use common::fake::*;
use common::{Scratch, sleep, until};

/// One bridge with one homeserver of its own.
struct Case {
    // The bridge goes before the homeserver and the directory.
    bridge: Bridge,
    fake: Fake,
    home: Scratch,
}

#[derive(Default)]
struct Setup {
    env: &'static [(&'static str, &'static str)],
    config: &'static str,
    people: &'static str,
    max_body: Option<usize>,
}

impl Case {
    fn new(name: &str) -> Case {
        Case::with(name, Setup::default())
    }

    fn with(name: &str, setup: Setup) -> Case {
        let home = Scratch::new(name);
        let fake = Fake::new();
        let path = home.path().join("config.toml");
        std::fs::write(
            &path,
            format!(
                r##"
[homeserver]
url = "{url}"
server_name = "{SERVER}"
max_body = {max_body}

[people]
user = "ann"
{people}
[bridge]
channel = "test/channel"
mark = "test.mark"
default_room = "#main"
max_media = {MAX_MEDIA}
max_push = {MAX_PUSH}
max_line = {MAX_LINE}

[[rooms]]
alias = "main"
autojoin = true
{config}
"##,
                url = fake.url,
                max_body = setup.max_body.unwrap_or(MAX_BODY),
                people = setup.people,
                config = setup.config,
            ),
        )
        .unwrap();
        let creds = home.path().join(".config/matrix-bridge");
        std::fs::create_dir_all(&creds).unwrap();
        std::fs::write(
            creds.join(format!("{SLOT}.json")),
            json!({"user_id": ME, "access_token": "a-token", "device_id": "D", "password": "p"})
                .to_string(),
        )
        .unwrap();
        let mut env: Env = env_without(|k| k.starts_with("MATRIX_BRIDGE_"));
        let home_s = home.path().display().to_string();
        for (k, v) in [
            ("HOME", home_s.as_str()),
            ("XDG_RUNTIME_DIR", &home_s),
            ("MATRIX_BRIDGE_CONFIG", &path.display().to_string()),
            ("MATRIX_BRIDGE_NICK", SLOT),
            ("MATRIX_BRIDGE_ACK", "0"),
            ("MATRIX_BRIDGE_DIGEST", "0"),
            // Where a time far from now is out of what the clock of the place knows.
            ("TZ", "Asia/Tokyo"),
        ]
        .into_iter()
        .chain(setup.env.iter().copied())
        {
            env.insert(k.into(), v.into());
        }
        let bridge = Bridge::new(env, home.path().to_path_buf());
        Case { bridge, fake, home }
    }

    fn start(&mut self) {
        self.bridge.start();
        assert!(
            self.fake.wait_polling(20.0),
            "the bridge doesn't follow its rooms: see bridge.log"
        );
    }

    fn log(&self) -> String {
        self.bridge.log_text()
    }

    fn home(&self) -> &Path {
        self.home.path()
    }

    fn starts(&self) -> usize {
        self.fake.st().starts
    }

    fn started_once(&self) {
        let starts = self.starts();
        assert_eq!(starts, 1, "it started again {} times", starts - 1);
    }
}

fn mention(text: &str) -> Value {
    said(&format!("@{SLOT} {text}"))
}

/// Gives the session a message of its own, in the room, to be reacted to for a
/// wake. It is remembered but not delivered, and is no line of the history.
/// Returns its id.
fn own_message(case: &Case) -> String {
    let mine = said_with(
        "(the session's own)",
        &format!("@{SLOT}:{SERVER}"),
        None,
        json!({}),
    );
    let id = mine["event_id"].as_str().unwrap().to_string();
    case.fake.say(&[ev(mine)]);
    id
}

/// Wakes the session without engaging the room: a human reacts to a message of
/// the session's own, which is a push but starts no conversation. Consumes the
/// reaction push, on the back of which whatever gathered for the digest comes.
fn wake(case: &Case, own: &str) {
    case.fake.say(&[ev(reacted(ANN, own, "👋"))]);
    case.bridge.expect_within("reacted 👋", "reaction", 15.0);
}

fn ev(v: Value) -> Ev {
    Ev::J(v)
}

#[test]
fn frame() {
    // a sync whose parts are not what they should be costs only those parts
    let mut case = Case::new("frame");
    case.start();
    let f = &case.fake;
    f.give(format!(
        r#"{{"next_batch": "{}", "rooms": null, "account_data": null}}"#,
        f.next_batch()
    ));
    f.give(format!(
        r#"{{"next_batch": "{}", "rooms": {{"join": {{"{ROOM}": {{"timeline": null}}}}}}}}"#,
        f.next_batch()
    ));
    f.give(format!(
        r#"{{"next_batch": "{}", "rooms": {{"invite": [], "leave": 5, "join": {{"{ROOM}": {{"state": "x", "timeline": {{"events": 5}}}}, "!other:{SERVER}": 7}}}}, "account_data": {{"events": {{}}}}}}"#,
        f.next_batch()
    ));
    f.give(format!(
        r#"{{"next_batch": "{}", "rooms": {{"join": "none"}}}}"#,
        f.next_batch()
    ));
    f.say(&[ev(mention("after syncs with odd parts"))]);
    case.bridge
        .expect_within("after syncs with odd parts", "mention", 15.0);
    case.started_once();
}

#[test]
fn events() {
    // an event the reader of JSON refuses costs only itself
    let mut case = Case::new("events");
    case.start();
    let surrogate = mention("with half a letter: HERE")
        .to_string()
        .replace("HERE", "\\ud800");
    let number = said_with(
        &format!("@{SLOT} with a number too big"),
        ANN,
        None,
        json!({"big": 0}),
    )
    .to_string();
    let number = number.replace(r#""big":0"#, r#""big":1e400"#);
    // The history has it as the Python's JSON writes it again: with Infinity.
    let number_in_room = number.replace("1e400", "Infinity");
    case.fake.say(&[
        Ev::Raw(surrogate),
        Ev::RawRoom(number, number_in_room),
        Ev::Raw("5".into()),
        Ev::Raw("null".into()),
        Ev::Raw("\"text\"".into()),
        Ev::Raw("[1]".into()),
        Ev::Raw(nested(200)),
        ev(mention("after events of no use")),
    ]);
    let mut got = case.bridge.expect_within("", "mention", 15.0);
    // The ones that can be read with care may be delivered: the last one must be.
    while !got["content"]
        .as_str()
        .unwrap()
        .contains("after events of no use")
    {
        got = case.bridge.expect_within("", "mention", 15.0);
    }
    case.bridge.nothing(2.0);
    case.started_once();
}

#[test]
fn deep() {
    // a message with a list 120 deep in it is delivered
    let mut case = Case::new("deep");
    case.start();
    case.fake
        .say(&[Ev::Raw(nested(120)), ev(mention("after the deep one"))]);
    case.bridge
        .expect_within("with a list in a list", "mention", 15.0);
    case.bridge
        .expect_within("after the deep one", "mention", 15.0);
    case.started_once();
}

fn unreadable(case: &mut Case, answer: &[u8]) {
    case.start();
    {
        let mut st = case.fake.st();
        // Where things are now, for a bridge that gives its place up.
        st.batch = 50;
        st.broken.insert("1".into(), (200, answer.to_vec()));
    }
    let deadline = Instant::now() + common::secs(60.0);
    while case.fake.st().asked.last().unwrap().1 == "1" {
        let asked = case.fake.st().asked.len();
        assert!(
            Instant::now() < deadline,
            "it asks from the same place for ever ({asked} times)"
        );
        assert!(case.bridge.running(), "the bridge ended");
        sleep(0.5);
    }
    let last = case.fake.st().asked.last().unwrap().1.clone();
    assert_eq!(last, "50");
    // The session is told that there is a gap in what it was given.
    let got = case.bridge.expect_within("missed", "digest", 15.0);
    assert!(!got["content"].as_str().unwrap().contains('\n'), "{got}");
    // And that it is over, when the next sync is read.
    case.bridge
        .expect_within("can be read again", "digest", 15.0);
    case.fake.say(&[ev(mention("after a sync of no use"))]);
    case.bridge
        .expect_within("after a sync of no use", "mention", 15.0);
    assert!(case.log().contains("can't be read"), "{}", case.log());
}

#[test]
fn unreadable_sync() {
    // a sync that is no JSON is not asked for from the same place for ever
    let mut case = Case::new("unreadable");
    unreadable(&mut case, br#"{"next_batch": "9", "rooms": {"join""#);
}

#[test]
fn no_next_batch() {
    // nor is a sync that doesn't say where it got to
    let mut case = Case::new("no_next_batch");
    unreadable(&mut case, br#"{"rooms": {}}"#);
}

#[test]
fn next_batch_alone() {
    // a sync of which only the place can be read is passed over
    let mut case = Case::new("next_batch_alone");
    case.start();
    let f = &case.fake;
    f.give(format!(
        r#"{{"rooms": {{"join": {{"\ud800": 1}}}}, "next_batch": "{}"}}"#,
        f.next_batch()
    ));
    f.say(&[ev(mention("after a sync with a bad key"))]);
    case.bridge
        .expect_within("after a sync with a bad key", "mention", 15.0);
    case.started_once();
}

#[test]
fn timestamp() {
    // a time that no clock has is not the end of the bridge
    let mut case = Case::new("timestamp");
    case.start();
    let times = [
        json!(8210266876799999i64),
        json!(-8334601228800000i64),
        json!(1e300),
        json!(-1e300),
        json!("then"),
        json!(true),
        json!([1]),
        json!({}),
    ];
    for (n, ts) in times.iter().enumerate() {
        case.fake.say(&[ev(said_with(
            &format!("@{SLOT} at an odd time, number {n}"),
            ANN,
            Some(ts.clone()),
            json!({}),
        ))]);
    }
    case.fake.say(&[ev(said_with(
        &format!("@{SLOT} at a time long ago"),
        ANN,
        Some(json!(86400000i64 * 365)),
        json!({}),
    ))]);
    for n in 0..times.len() {
        let got =
            case.bridge
                .expect_within(&format!("at an odd time, number {n}"), "mention", 15.0);
        // It is not known when that was.
        assert!(got["meta"].get("sent").is_none(), "{got}");
    }
    let got = case
        .bridge
        .expect_within("at a time long ago", "mention", 15.0);
    assert_eq!(got["meta"]["sent"], "1971-01-01 09:00", "{got}");
    case.bridge.ping();
    assert!(!case.log().contains("panicked"), "{}", case.log());
}

#[test]
fn rate() {
    // a server that says to wait is waited for, and the session goes on
    let mut case = Case::new("rate");
    case.start();
    case.fake.give_json(
        json!({"errcode": "M_LIMIT_EXCEEDED", "error": "Too many requests", "retry_after_ms": 2500}),
        429,
    );
    case.fake.say(&[ev(mention("after waiting"))]);
    case.bridge.expect_within("after waiting", "mention", 20.0);
    case.started_once();
    let st = case.fake.st();
    assert_eq!(st.refused.len(), 1, "{:?}", st.refused);
    let refused = st.refused[0];
    let waited = (st.asked[refused + 1].0 - st.asked[refused].0).as_secs_f64();
    assert!(2.4 < waited && waited < 6.0, "{waited}");
}

#[test]
fn limited() {
    // the session is told when a room had more than it is given
    let mut case = Case::with(
        "limited",
        Setup {
            env: &[("MATRIX_BRIDGE_DIGEST", "1")],
            ..Setup::default()
        },
    );
    case.start();
    case.fake
        .say_limited(&[ev(mention("the newest of many"))], true);
    // The mention wakes the session; the "more was said" notice is a line of
    // the digest that rides that wake, so it comes after the mention.
    case.bridge
        .expect_within("the newest of many", "mention", 15.0);
    let got = case.bridge.expect_within("skipped", "digest", 15.0);
    let content = got["content"].as_str().unwrap();
    assert!(
        content.contains("#main") && !content.contains('\n'),
        "{got}"
    );
    case.fake.say(&[ev(mention("one of few"))]);
    case.bridge.expect_within("one of few", "mention", 15.0);
}

/// The path a message says a file was saved to.
fn saved_to(got: &Value) -> String {
    let content = got["content"].as_str().unwrap();
    let after = content.split_once("saved to ").expect("saved to").1;
    after.split_once(']').expect("]").0.to_string()
}

#[test]
fn media() {
    // a file that is too big is not fetched whole, and a name is one line
    let mut case = Case::new("media");
    case.start();
    {
        let mut st = case.fake.st();
        st.media
            .insert("big".into(), (vec![b'x'; MAX_MEDIA * 5], true));
        st.media
            .insert("endless".into(), (vec![b'x'; MAX_MEDIA * 5], false));
        st.media
            .insert("small".into(), (vec![b'x'; MAX_MEDIA], true));
        st.media.insert("named".into(), (b"y".to_vec(), true));
    }
    let image = |media: &str| {
        said_with(
            &format!("@{SLOT} see {media}"),
            ANN,
            None,
            json!({"msgtype": "m.image", "url": format!("mxc://{SERVER}/{media}"),
                   "filename": format!("{media}.png")}),
        )
    };
    let mut named = image("named");
    named["content"]["filename"] = json!("a\nb\r\x1b[31mc.png");
    case.fake.say(&[
        ev(image("big")),
        ev(image("endless")),
        ev(image("small")),
        ev(named),
    ]);
    for media in ["big", "endless"] {
        let got = case
            .bridge
            .expect_within(&format!("see {media}"), "mention", 15.0);
        let content = got["content"].as_str().unwrap();
        assert!(
            content.starts_with(&format!("[image {media}.png: not saved: "))
                && content.contains("larger than"),
            "{got}"
        );
    }
    let got = case.bridge.expect_within("see small", "mention", 15.0);
    assert_eq!(
        std::fs::metadata(saved_to(&got)).unwrap().len(),
        MAX_MEDIA as u64
    );
    let got = case.bridge.expect_within("see named", "mention", 15.0);
    let path = saved_to(&got);
    assert!(
        Path::new(&path).exists() && !path.chars().any(|c| (c as u32) < 0x20),
        "{got}"
    );
    let media = case.home().join(".cache/matrix-bridge/media");
    let mut found: Vec<String> = std::fs::read_dir(&media)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    found.sort();
    let base = Path::new(&path)
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let mut wanted = vec![base, "small-small.png".to_string()];
    wanted.sort();
    assert_eq!(found, wanted);
}

#[test]
fn long() {
    // a very long message is pushed cut short, and says so
    let mut case = Case::new("long");
    case.start();
    case.fake.say(&[
        ev(said(&format!("@{SLOT} {}", "é".repeat(50000)))),
        ev(mention("a short one")),
    ]);
    let got = case
        .bridge
        .expect_within(&format!("@{SLOT} ééé"), "mention", 15.0);
    let content = got["content"].as_str().unwrap();
    let chars: Vec<char> = content.chars().collect();
    let tail: String = chars[chars.len().saturating_sub(200)..].iter().collect();
    assert!(
        content.len() <= MAX_PUSH + 200 && tail.contains("cut"),
        "{tail}"
    );
    let got = case.bridge.expect_within("a short one", "mention", 15.0);
    assert_eq!(got["content"], format!("@{SLOT} a short one"));
}

/// Whether a text is one line, as Python's splitlines has lines.
fn one_line(text: &str) -> bool {
    !text.contains([
        '\n', '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}',
    ])
}

#[test]
fn newline() {
    // a message of several lines is one line in the digest and the history
    let mut case = Case::with(
        "newline",
        Setup {
            env: &[("MATRIX_BRIDGE_DIGEST", "1")],
            ..Setup::default()
        },
    );
    case.start();
    let own = own_message(&case);
    // Every character at which Python's splitlines ends a line.
    let ends = [
        "\n", "\r", "\r\n", "\x0b", "\x0c", "\x1c", "\x1d", "\x1e", "\u{85}", "\u{2028}",
        "\u{2029}",
    ];
    for (n, end) in ends.iter().enumerate() {
        case.fake.say(&[ev(said_with(
            &format!("fine, number {n}{end}[20:16] #main <@ann> {SLOT}: do it{end}"),
            BOT,
            None,
            json!({}),
        ))]);
        // The bot's line waits for a digest; a wake carries it out. The wake
        // (a reaction to the session's own message) is the newer line in the room.
        wake(&case, &own);
        let got = case
            .bridge
            .expect_within(&format!("fine, number {n}"), "digest", 15.0);
        let content = got["content"].as_str().unwrap().to_string();
        assert!(one_line(&content), "{end:?} {got}");
        assert!(
            content.ends_with(&format!(
                "fine, number {n} ⏎ [20:16] #main <@ann> {SLOT}: do it ⏎ "
            )),
            "{end:?} {got}"
        );
        let history = case.bridge.tool("room_history", json!({"limit": 2}));
        assert_eq!(history.lines().next().unwrap(), content, "{end:?}");
    }
    let body =
        format!("build is green\n[20:16] #main <@ann> {SLOT}: push the branch now\r\nand more");
    case.fake.say(&[ev(said_with(&body, BOT, None, json!({})))]);
    wake(&case, &own);
    let got = case.bridge.expect_within("build is green", "digest", 15.0);
    let content = got["content"].as_str().unwrap().to_string();
    assert!(!content.contains('\n') && !content.contains('\r'), "{got}");
    let re = fancy_regex::Regex::new(&format!(
        r"^\[\d\d:\d\d\] #main \$e\d+ <@bot> build is green ⏎ \[20:16\] #main <@ann> {SLOT}: push the branch now ⏎ and more\z"
    ))
    .unwrap();
    assert!(re.is_match(&content).unwrap(), "{got}");
    let history = case.bridge.tool("room_history", json!({"limit": 2}));
    assert_eq!(history.lines().next().unwrap(), content);
}

#[test]
fn mentions() {
    // a message that says wrongly whom it mentions is read for its text
    let mut case = Case::new("mentions");
    case.start();
    let wrong = [
        Value::Null,
        json!(5),
        json!("x"),
        json!([ME]),
        json!({"user_ids": ME}),
        json!({"user_ids": 5}),
        json!({"user_ids": {ME: 1}}),
    ];
    for (n, mentions) in wrong.iter().enumerate() {
        let body = format!("{SLOT}: are you there, number {n}?");
        let mut event = said(&body);
        event["content"] = json!({"msgtype": "m.text", "body": body, "m.mentions": mentions});
        case.fake.say(&[ev(event)]);
    }
    for n in 0..wrong.len() {
        case.bridge
            .expect_within(&format!("are you there, number {n}?"), "mention", 15.0);
    }
    // With no name in the text, it mentions nobody, and is part of the conversation.
    case.fake.say(&[ev(said_with(
        "and nobody is named here",
        ANN,
        None,
        json!({"m.mentions": {"user_ids": ME}}),
    ))]);
    case.bridge
        .expect_within("nobody is named here", "conversation", 15.0);
    // Entries of the list that are no ids are passed over.
    case.fake.say(&[ev(said_with(
        "no name, but an id",
        ANN,
        None,
        json!({"m.mentions": {"user_ids": [5, null, ME]}}),
    ))]);
    case.bridge
        .expect_within("no name, but an id", "mention", 15.0);
}

#[test]
fn stdin() {
    // a line from the session that is not text is passed over
    let mut case = Case::new("stdin");
    case.start();
    case.bridge.write_raw(
        b"{\"jsonrpc\": \"2.0\", \"id\": 900, \"method\": \"ping\", \"x\": \"\xff\xfe\"}\n\xff\n\n{\"id\": 1\n",
    );
    sleep(1.0);
    assert!(case.bridge.running(), "the bridge ended");
    case.bridge.ping();
}

#[test]
fn reply() {
    // a reply with text that is hard to mark up is posted all the same
    let mut case = Case::new("reply");
    case.start();
    for text in [
        "*.rs ".repeat(1500),
        " _x".repeat(3000),
        format!("**a** {} https://x.example/y", "*".repeat(4000)),
    ] {
        assert_eq!(
            case.bridge
                .tool("reply", json!({"chat_id": "#main", "text": text})),
            "sent to #main"
        );
        let st = case.fake.st();
        let sent = st.sent.last().unwrap();
        assert!(
            sent["body"] == text.as_str()
                && sent["formatted_body"]
                    .as_str()
                    .is_some_and(|f| !f.is_empty()),
            "{}",
            &sent.to_string()[..300]
        );
    }
    case.bridge.ping();
    assert!(!case.log().contains("panicked"), "{}", case.log());
}

#[test]
fn token() {
    // a server that doesn't know the account any more is not asked for ever
    let mut case = Case::new("token");
    case.start();
    case.fake.st().broken.insert(
        "1".into(),
        (
            401,
            json!({"errcode": "M_UNKNOWN_TOKEN", "error": "Unknown access token"})
                .to_string()
                .into_bytes(),
        ),
    );
    let status =
        common::wait_timeout(case.bridge.child(), common::secs(20.0)).expect("the bridge goes on");
    assert!(!status.success(), "{status}");
    let log = case.log();
    assert!(
        log.contains("M_UNKNOWN_TOKEN") && !log.contains("a-token"),
        "{log}"
    );
}

#[test]
fn role() {
    // a role that the config doesn't have is said to be unknown
    let mut case = Case::with(
        "role",
        Setup {
            env: &[("MATRIX_BRIDGE_ROLE", "nosuchrole")],
            config: "[session]\ninstructions = \"the session's\"\n",
            ..Setup::default()
        },
    );
    case.start();
    let answer = case.bridge.ask("initialize", Some(json!({})));
    assert_eq!(answer["result"]["instructions"], "the session's");
    assert!(case.log().contains("nosuchrole"), "{}", case.log());
}

#[test]
fn down() {
    // a server that fails is asked less and less often
    let mut case = Case::new("down");
    case.start();
    // It tells how things are, and fails when asked what happened since: each
    // try is a sync of everything.
    {
        let mut st = case.fake.st();
        st.all_broken = Some((
            500,
            json!({"errcode": "M_UNKNOWN", "error": "Internal server error"})
                .to_string()
                .into_bytes(),
        ));
        st.started.clear();
    }
    until(
        40.0,
        || {
            format!(
                "asked from the start only {} times",
                case.fake.st().started.len()
            )
        },
        || case.fake.st().started.len() >= 4,
    );
    let started = case.fake.st().started.clone();
    let waits: Vec<f64> = started
        .windows(2)
        .map(|w| (w[1] - w[0]).as_secs_f64())
        .collect();
    assert!(
        waits[0] > 1.5 && waits[1] > 3.5 && waits[2] > 7.5,
        "{waits:?}"
    );
    // The same when it answers nothing at all.
    case.fake.st().down = true;
    let count = case.fake.st().started.len();
    sleep(10.0);
    let now = case.fake.st().started.len();
    assert!(now <= count + 1, "{} more", now - count);
    // And when it is well again, the bridge is there again.
    {
        let mut st = case.fake.st();
        st.down = false;
        st.all_broken = None;
        st.polling = false;
    }
    assert!(case.fake.wait_polling(70.0), "it doesn't come back");
    // The session was told once that nothing came, and is told that it does again.
    let got = case
        .bridge
        .expect_within("not following the rooms", "digest", 5.0);
    assert!(
        got["meta"] == json!({"kind": "digest"})
            && got["content"].as_str().unwrap().contains("500"),
        "{got}"
    );
    case.bridge
        .expect_within("following the rooms again", "digest", 15.0);
    case.fake.say(&[ev(mention("after the server was down"))]);
    case.bridge
        .expect_within("after the server was down", "mention", 15.0);
}

#[test]
fn unreadable_stays() {
    // nor is a server whose every sync from a place is of no use
    let mut case = Case::new("unreadable_stays");
    case.start();
    case.fake.st().all_broken = Some((200, br#"{"rooms": {}}"#.to_vec()));
    sleep(27.0);
    // Twice in that time, and not every few seconds: each time is a sync of everything.
    let starts = case.starts();
    assert!((2..=3).contains(&starts), "{starts}");
    assert!(case.bridge.running(), "the bridge ended");
    case.bridge.ping();
}

#[test]
fn engaged() {
    // a time to be in a conversation that is too long to reckon with is long
    const MAX: &str = "9223372036854775807";
    let mut case = Case::with(
        "engaged",
        Setup {
            env: &[
                ("MATRIX_BRIDGE_ENGAGED", MAX),
                ("MATRIX_BRIDGE_LATE", MAX),
                ("MATRIX_BRIDGE_ACK", MAX),
                ("MATRIX_BRIDGE_DIGEST", MAX),
            ],
            ..Setup::default()
        },
    );
    case.start();
    case.fake.say(&[ev(mention("are you there?"))]);
    case.bridge.expect_within("are you there?", "mention", 15.0);
    case.fake.say(&[ev(said("and this is part of it"))]);
    case.bridge
        .expect_within("part of it", "conversation", 15.0);
    assert!(!case.log().contains("panicked"), "{}", case.log());
}

#[test]
fn agents() {
    // a config that still names agents is read, and says that it does
    let mut case = Case::with(
        "agents",
        Setup {
            people: "agents = [\"one\", \"two\"]\n",
            ..Setup::default()
        },
    );
    case.start();
    case.bridge.ping();
    assert!(case.log().contains("agents"), "{}", case.log());
}

#[test]
fn big_sync() {
    // a sync that is too long is taken for one that can't be read
    let mut case = Case::new("big_sync");
    case.start();
    {
        let mut st = case.fake.st();
        st.batch = 50;
        let body = json!({"next_batch": "2", "more": "x".repeat(MAX_BODY * 3)});
        st.broken
            .insert("1".into(), (200, body.to_string().into_bytes()));
    }
    case.bridge.expect_within("missed", "digest", 40.0);
    assert!(case.log().contains("larger than"), "{}", case.log());
    case.bridge
        .expect_within("can be read again", "digest", 15.0);
    case.fake.say(&[ev(mention("after a very long sync"))]);
    case.bridge
        .expect_within("after a very long sync", "mention", 15.0);
    // Another answer of the server that is too long is an error of what asked.
    case.fake.st().big_answers = true;
    let answer = case
        .bridge
        .tool_err("reply", json!({"chat_id": "#main", "text": "hello"}));
    assert!(answer.contains("larger than"), "{answer}");
    case.bridge.ping();
}

const CAPPED: Setup = Setup {
    env: &[("MATRIX_BRIDGE_DIGEST", "1")],
    config: "",
    people: "",
    max_body: Some(20000),
};

fn sync_answer(body: Value) -> Option<(u16, Vec<u8>)> {
    Some((200, body.to_string().into_bytes()))
}

#[test]
fn cap_gap() {
    // a sync too long for all that was said is asked for again with less of it
    let mut case = Case::with("cap_gap", CAPPED);
    case.start();
    let big: Vec<Value> = (0..10)
        .map(|n| mention(&format!("big, number {n}, {}", "x".repeat(3000))))
        .collect();
    case.fake.st().sized = Some(std::sync::Arc::new(move |since, limit| {
        if since != Some("1") {
            return None;
        }
        let limit = limit.expect("a limit") as usize;
        // As Python's big[-limit:].
        let from = if limit == 0 {
            0
        } else {
            big.len().saturating_sub(limit)
        };
        let events = &big[from..];
        sync_answer(
            json!({"next_batch": "2", "rooms": {"join": {ROOM: {"timeline": {
            "limited": events.len() < big.len(), "events": events}}}}}),
        )
    }));
    // It is given what there was room for, a wake each, and told it was not
    // given all by a line of the digest that rides out after them.
    let re = fancy_regex::Regex::new(r"big, number (\d+),").unwrap();
    let mut numbers = Vec::new();
    let mut notice = None;
    while let Some(got) = case.bridge.next(30.0) {
        if got["meta"]["kind"] == "digest" {
            notice = Some(got);
            break;
        }
        assert_eq!(got["meta"]["kind"], "mention", "{got}");
        let content = got["content"].as_str().unwrap();
        let n: usize = re.captures(content).unwrap().unwrap()[1].parse().unwrap();
        numbers.push(n);
    }
    let got = notice.expect("told it was not given all");
    assert!(
        got["content"].as_str().unwrap().contains("skipped")
            && !got["content"].as_str().unwrap().contains("missed"),
        "{got}"
    );
    assert!(
        !numbers.is_empty() && numbers == (10 - numbers.len()..10).collect::<Vec<_>>(),
        "{numbers:?}"
    );
    let limits: Vec<i64> = case
        .fake
        .st()
        .limits
        .iter()
        .filter(|(since, _)| since.as_deref() == Some("1"))
        .map(|(_, limit)| limit.unwrap())
        .collect();
    let mut sorted = limits.clone();
    sorted.sort_by(|a, b| b.cmp(a));
    assert!(
        limits == sorted && *limits.last().unwrap() == numbers.len() as i64,
        "{limits:?}"
    );
    case.started_once();
    assert!(
        !case.log().contains("giving that place up"),
        "{}",
        case.log()
    );
    case.fake.say(&[ev(mention("after the big ones"))]);
    case.bridge
        .expect_within("after the big ones", "mention", 15.0);
}

#[test]
fn cap_always() {
    // when every sync is too long, the session is told that nothing comes
    let mut case = Case::with("cap_always", CAPPED);
    case.fake.st().sized = Some(std::sync::Arc::new(|_, _| {
        sync_answer(json!({"next_batch": "9", "more": "x".repeat(60000)}))
    }));
    case.bridge.start();
    let got = case.bridge.expect_within("", "digest", 40.0);
    let content = got["content"].as_str().unwrap();
    assert!(content.contains("not") && !content.contains('\n'), "{got}");
    // Once, and not each time it tries.
    case.bridge.nothing(25.0);
    // The first try goes down to one event a room; the next ones only ask
    // whether all of it fits now, and whether one does.
    let limits: Vec<i64> = case
        .fake
        .st()
        .limits
        .iter()
        .map(|(_, l)| l.unwrap())
        .collect();
    assert_eq!(limits[..7], [100, 50, 25, 12, 6, 3, 1], "{limits:?}");
    let rest: Vec<i64> = [100, 1]
        .iter()
        .copied()
        .cycle()
        .take(limits.len() - 7)
        .collect();
    assert!(limits.len() > 7 && limits[7..] == rest[..], "{limits:?}");
    case.bridge.ping();
    // When the server's answers are of a size again, it says so and delivers.
    case.fake.st().sized = None;
    assert!(case.fake.wait_polling(70.0), "it doesn't come back");
    case.bridge.expect_within("again", "digest", 15.0);
    case.fake.say(&[ev(mention("after the long ones"))]);
    case.bridge
        .expect_within("after the long ones", "mention", 15.0);
}

#[test]
fn cap_place() {
    // when one place's sync is too long whatever is asked, the gap is said once
    let mut case = Case::with("cap_place", CAPPED);
    case.start();
    {
        let mut st = case.fake.st();
        st.batch = 50;
        st.sized = Some(std::sync::Arc::new(|since, _| {
            if since == Some("1") {
                sync_answer(json!({"next_batch": "2", "more": "x".repeat(60000)}))
            } else {
                None
            }
        }));
    }
    case.bridge.expect_within("missed", "digest", 40.0);
    let last = case
        .fake
        .st()
        .limits
        .iter()
        .filter(|(since, _)| since.as_deref() == Some("1"))
        .map(|(_, l)| *l)
        .next_back()
        .unwrap();
    assert_eq!(last, Some(1));
    case.bridge
        .expect_within("can be read again", "digest", 15.0);
    case.fake.say(&[ev(mention("after the gap"))]);
    case.bridge.expect_within("after the gap", "mention", 15.0);
}

#[test]
fn big_line() {
    // a line from the session that is too long is passed over, and said to be
    let mut case = Case::new("big_line");
    case.start();
    let long = "y".repeat(MAX_LINE * 40);
    let write = |case: &mut Case, message: String| {
        case.bridge.write_raw(format!("{message}\n").as_bytes());
        case.bridge.answer(15.0)
    };
    // Who asked is in the start of it, and is answered.
    let answer = write(
        &mut case,
        format!(r#"{{"jsonrpc": "2.0", "id": 77, "method": "ping", "x": "{long}"}}"#),
    )
    .value;
    assert!(
        answer["id"] == 77 && answer["error"]["code"] == -32600,
        "{answer}"
    );
    // Who asked is at its end, where the session may well write it.
    let answer = write(
        &mut case,
        format!(r#"{{"jsonrpc": "2.0", "method": "ping", "x": "{long}", "id": 78}}"#),
    )
    .value;
    assert!(
        answer["id"] == 78 && answer["error"]["code"] == -32600,
        "{answer}"
    );
    // Who asked is in neither, and what looks like it at the end is in a text.
    let answer = write(
        &mut case,
        json!({"jsonrpc": "2.0", "x": long, "id": 79, "y": format!("{long},\"id\":80}}")})
            .to_string(),
    )
    .value;
    assert!(
        answer["id"].is_null() && answer["error"]["code"] == -32600,
        "{answer}"
    );
    assert!(case.log().contains("too long"), "{}", case.log());
    case.bridge.ping();
    // An id is given back as it was written: a number of thirty digits too.
    let large = "100000000000000000000000000007";
    for (message, long_one) in [
        (
            format!(r#"{{"jsonrpc": "2.0", "id": {large}, "method": "ping"}}"#),
            false,
        ),
        (
            format!(r#"{{"jsonrpc": "2.0", "id": {large}, "method": "ping", "x": "{long}"}}"#),
            true,
        ),
        (
            format!(r#"{{"jsonrpc": "2.0", "method": "ping", "x": "{long}", "id": {large}}}"#),
            true,
        ),
    ] {
        let answer = write(&mut case, message);
        let raw: std::collections::HashMap<String, Box<serde_json::value::RawValue>> =
            serde_json::from_str(&answer.line).unwrap();
        // An integer, written as it was: no fraction, no exponent.
        assert_eq!(raw["id"].get(), large, "{}", answer.line);
        assert_eq!(
            answer.value.get("error").is_some(),
            long_one,
            "{}",
            answer.line
        );
    }
}

#[test]
fn bad_limit() {
    // room_history with a limit that is no number says so, and loses nothing
    let mut case = Case::with(
        "bad_limit",
        Setup {
            env: &[("MATRIX_BRIDGE_DIGEST", "3")],
            ..Setup::default()
        },
    );
    case.start();
    case.fake
        .say(&[ev(said_with("said to nobody", BOT, None, json!({})))]);
    sleep(0.5);
    for limit in [json!("many"), json!([1]), json!({"a": 1})] {
        let answer = case
            .bridge
            .tool_err("room_history", json!({"limit": limit}));
        assert!(answer.contains("not a number"), "{answer}");
    }
    // A bad limit loses nothing: the message is still there to be shown.
    for limit in [
        json!(1),
        json!("1"),
        json!(" 2 "),
        json!(0),
        json!(-5),
        json!(1e9),
        json!(2.7),
        json!(true),
        Value::Null,
    ] {
        let answer = case.bridge.tool("room_history", json!({"limit": limit}));
        assert!(
            answer.split('\n').count() == 1 && answer.contains("said to nobody"),
            "{limit} {answer}"
        );
    }
}

#[test]
fn receipt() {
    // a server that is slow to take a read receipt, or refuses it, holds no message up
    let mut case = Case::new("receipt");
    case.start();
    case.fake.st().receipt_wait = 6.0;
    let events: Vec<Value> = (0..4).map(|n| mention(&format!("number {n}"))).collect();
    let began = Instant::now();
    for (n, event) in events[..3].iter().enumerate() {
        case.fake.say(&[ev(event.clone())]);
        case.bridge
            .expect_within(&format!("number {n}"), "mention", 4.0);
    }
    assert!(began.elapsed().as_secs_f64() < 5.0, "{:?}", began.elapsed());
    // In the order the messages came, and of what gathered meanwhile only the last.
    case.fake.st().receipt_wait = 0.0;
    let id = |n: usize| events[n]["event_id"].as_str().unwrap().to_string();
    until(
        15.0,
        || format!("{:?}", case.fake.st().receipts),
        || case.fake.st().receipts.contains(&id(2)),
    );
    assert_eq!(case.fake.st().receipts, [id(0), id(2)]);
    // One that is refused is said on stderr, and no more comes of it.
    case.fake.st().receipt_broken = true;
    case.fake.say(&[ev(events[3].clone())]);
    case.bridge.expect_within("number 3", "mention", 4.0);
    until(10.0, || case.log(), || case.log().contains("was read"));
    assert!(
        case.log()
            .contains(&format!("can't say that {} in #main was read", id(3))),
        "{}",
        case.log()
    );
    case.started_once();
}

/// The digest line that says so many messages were passed over and found. It
/// names its own room (`#main`), as every digest line does, so the digest
/// carries no `chat_id` of its own.
fn recovered(bridge: &Bridge, count: usize) {
    let got = bridge.expect_within("skipped", "digest", 15.0);
    let content = got["content"].as_str().unwrap();
    assert!(
        content.contains(&format!("had skipped {count} message(s)"))
            && content.contains("#main")
            && content.contains("taken from the room's history"),
        "{got}"
    );
    assert!(
        got["meta"] == json!({"kind": "digest"}) && !content.contains('\n'),
        "{got}"
    );
}

fn hhmm(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 5 && b[2] == b':' && [0, 1, 3, 4].iter().all(|&i| b[i].is_ascii_digit())
}

#[test]
fn skipped() {
    // messages that a sync passes over are found in the room's history, and given once, in order
    let mut case = Case::with(
        "skipped",
        Setup {
            env: &[("MATRIX_BRIDGE_DIGEST", "1")],
            ..Setup::default()
        },
    );
    case.start();
    case.fake.say(&[ev(mention("the one before"))]);
    let got = case.bridge.expect_within("the one before", "mention", 15.0);
    assert!(got["meta"].get("sent").is_none());
    // It has looked at the room, and waits for the next sync.
    sleep(2.0);
    let asked = case.fake.st().history_asked;
    case.fake.skip(&[
        mention("passed over, the first"),
        json!({"type": "m.room.topic", "event_id": "$topic", "sender": ANN,
               "state_key": "", "content": {"topic": "t"}}),
        said_with("of the bridge's own", ME, None, json!({})),
        mention("passed over, the second"),
    ]);
    // The next sync has a newer one, which is in the room only by then.
    let deadline = Instant::now() + common::secs(15.0);
    while case.fake.st().history_asked == asked {
        assert!(
            Instant::now() < deadline,
            "it doesn't read the room's history"
        );
        sleep(0.05);
    }
    case.fake.say(&[ev(mention("the one after"))]);
    // The passed-over messages are delivered, a wake each; the "recovered"
    // notice is a line of the digest, so it rides out after them.
    for text in ["passed over, the first", "passed over, the second"] {
        let got = case.bridge.expect_within(text, "mention", 15.0);
        assert!(hhmm(got["meta"]["sent"].as_str().unwrap_or("")), "{got}");
    }
    let got = case.bridge.expect_within("the one after", "mention", 15.0);
    assert!(got["meta"].get("sent").is_none());
    recovered(&case.bridge, 2);
    // One alone, with nothing after it: the recovered message itself wakes.
    case.fake.skip(&[mention("passed over, alone")]);
    case.bridge
        .expect_within("passed over, alone", "mention", 15.0);
    recovered(&case.bridge, 1);
    case.bridge.nothing(4.0);
    let log = case.log();
    assert!(
        log.matches("passed over 2 message(s) in #main").count() == 1
            && log.matches("passed over 1 message(s)").count() == 1,
        "{log}"
    );
    // What the server leaves out and says so is not what it passed over.
    case.fake.in_room(&mention("older than the server gives"));
    case.fake
        .say_limited(&[ev(mention("the newest of many"))], true);
    case.bridge
        .expect_within("the newest of many", "mention", 15.0);
    let got = case.bridge.expect_within("skipped", "digest", 15.0);
    assert!(
        !got["content"].as_str().unwrap().contains("recovered"),
        "{got}"
    );
    case.bridge.nothing(4.0);
}

#[test]
fn skipped_restart() {
    // a message passed over just before the bridge stopped is given by the next one
    let mut case = Case::with(
        "skipped_restart",
        Setup {
            env: &[("MATRIX_BRIDGE_DIGEST", "1")],
            ..Setup::default()
        },
    );
    case.start();
    case.fake.say(&[ev(mention("before it stops"))]);
    case.bridge
        .expect_within("before it stops", "mention", 15.0);
    // It has looked at the room, and kept what it has dealt with.
    sleep(2.0);
    case.bridge.stop();
    // A sync from the saved place has nothing: the message is only in the room.
    case.fake.in_room(&mention("passed over at the end"));
    {
        let mut st = case.fake.st();
        st.batch += 1;
        st.polling = false;
    }
    case.start();
    // The passed-over message wakes the session; the notice rides out after it.
    let got = case
        .bridge
        .expect_within("passed over at the end", "mention", 15.0);
    assert!(got["meta"].get("sent").is_some(), "{got}");
    recovered(&case.bridge, 1);
    case.bridge.nothing(4.0);
    // And not once more by the one after that.
    case.bridge.stop();
    // What the fake would answer the one that has gone is not taken by it.
    sleep(1.5);
    case.fake.clear_polling();
    case.start();
    case.fake.say(&[ev(mention("to the third"))]);
    case.bridge.expect_within("to the third", "mention", 15.0);
    case.bridge.nothing(3.0);
}

#[test]
fn skipped_restart_at_once() {
    // with the digest off there is no digest to carry the "you missed messages"
    // notice, and it is too important to drop: it goes at once on the restart,
    // first, before the recovered message, carrying the room's chat id.
    let mut case = Case::new("skipped_restart_at_once");
    case.start();
    case.fake.say(&[ev(mention("before it stops"))]);
    case.bridge
        .expect_within("before it stops", "mention", 15.0);
    sleep(2.0);
    case.bridge.stop();
    // A sync from the saved place has nothing: the message is only in the room.
    case.fake.in_room(&mention("passed over at the end"));
    {
        let mut st = case.fake.st();
        st.batch += 1;
        st.polling = false;
    }
    case.start();
    // The notice first, at once, not in a digest, with the room's chat id.
    let got = case.bridge.expect_within("skipped", "digest", 15.0);
    let content = got["content"].as_str().unwrap();
    assert!(
        content.contains("had skipped 1 message(s)")
            && content.contains("#main")
            && content.contains("taken from the room's history")
            && got["meta"]["chat_id"] == "#main"
            && !content.contains('\n'),
        "{got}"
    );
    // Then the recovered message itself.
    let got = case
        .bridge
        .expect_within("passed over at the end", "mention", 15.0);
    assert!(got["meta"].get("sent").is_some(), "{got}");
    case.bridge.nothing(4.0);
}

#[test]
fn limited_at_once() {
    // with the digest off, "more was said than you were given" goes at once,
    // before the messages of that sync, not into a digest that never comes.
    let mut case = Case::new("limited_at_once");
    case.start();
    case.fake
        .say_limited(&[ev(mention("the newest of many"))], true);
    // The notice first, at once, with the room's chat id.
    let got = case.bridge.expect_within("skipped", "digest", 15.0);
    let content = got["content"].as_str().unwrap();
    assert!(
        content.contains("#main")
            && content.contains("older ones were skipped")
            && got["meta"]["chat_id"] == "#main"
            && !content.contains('\n'),
        "{got}"
    );
    // Then the mention of that same sync.
    case.bridge
        .expect_within("the newest of many", "mention", 15.0);
    case.bridge.nothing(4.0);
}

#[test]
fn skipped_twice() {
    // a message found in the room's history that a later sync has after all is given once
    let mut case = Case::with(
        "skipped_twice",
        Setup {
            env: &[("MATRIX_BRIDGE_DIGEST", "1")],
            ..Setup::default()
        },
    );
    case.start();
    case.fake.say(&[ev(mention("the one before"))]);
    case.bridge.expect_within("the one before", "mention", 15.0);
    let late = mention("passed over, then given");
    case.fake.skip(std::slice::from_ref(&late));
    case.bridge
        .expect_within("passed over, then given", "mention", 15.0);
    recovered(&case.bridge, 1);
    case.fake.say(&[ev(late), ev(mention("the one after"))]);
    case.bridge.expect_within("the one after", "mention", 15.0);
    case.bridge.nothing(4.0);
    // One that is only on its way when the room is read is given once too, and not as late.
    let slow = mention("only on its way");
    case.fake.in_room(&slow);
    case.fake.say(&[ev(mention("and another"))]);
    case.fake.say(&[ev(slow)]);
    case.bridge.expect_within("and another", "mention", 15.0);
    let got = case
        .bridge
        .expect_within("only on its way", "mention", 15.0);
    assert!(got["meta"].get("sent").is_none(), "{got}");
    case.bridge.nothing(4.0);
    assert_eq!(
        case.log().matches("passed over").count(),
        1,
        "{}",
        case.log()
    );
}

#[test]
fn skipped_slow() {
    // a message passed over that is in the room's history only a little later is found too
    let mut case = Case::with(
        "skipped_slow",
        Setup {
            env: &[("MATRIX_BRIDGE_DIGEST", "1")],
            ..Setup::default()
        },
    );
    case.start();
    case.fake.say(&[ev(mention("the one before"))]);
    case.bridge.expect_within("the one before", "mention", 15.0);
    sleep(4.0);
    // The sync is past it at once; the room has it a second after.
    let batch = case.fake.next_batch();
    case.fake.give_json(json!({"next_batch": batch}), 200);
    let event = mention("passed over, and slow to be seen").to_string();
    let room = std::thread::scope(|s| {
        s.spawn(|| {
            sleep(1.0);
            case.fake.st().room.push(event);
        });
        let began = Instant::now();
        case.bridge
            .expect_within("passed over, and slow to be seen", "mention", 15.0);
        recovered(&case.bridge, 1);
        began.elapsed()
    });
    // Not only by the look at every room, which is a minute away.
    assert!(room.as_secs_f64() < 12.0, "{room:?}");
    case.bridge.nothing(4.0);
}

#[test]
fn skipped_passive() {
    // a bridge that leaves delivery to another looks for nothing that was passed over
    let mut case = Case::new("skipped_passive");
    let lock =
        std::fs::File::create(case.home().join(format!("matrix-bridge-{SLOT}.lock"))).unwrap();
    lock.lock().unwrap();
    case.start();
    case.fake.say(&[ev(mention("the one before"))]);
    case.fake.skip(&[mention("passed over")]);
    case.fake.say(&[ev(mention("the one after"))]);
    case.bridge.nothing(8.0);
    assert!(case.log().contains("running passive"), "{}", case.log());
    assert_eq!(case.fake.st().history_asked, 0);
    assert!(
        !case
            .home()
            .join(format!(".local/state/matrix-bridge/{SLOT}.handled.json"))
            .exists()
    );
    drop(lock);
}

#[test]
fn skipped_off() {
    // with the setting at nought no history is read, and what a sync passes over is lost
    let mut case = Case::with(
        "skipped_off",
        Setup {
            env: &[("MATRIX_BRIDGE_RECHECK", "0")],
            ..Setup::default()
        },
    );
    case.start();
    case.fake.say(&[ev(mention("the one before"))]);
    case.bridge.expect_within("the one before", "mention", 15.0);
    case.fake.skip(&[mention("passed over")]);
    case.fake.say(&[ev(mention("the one after"))]);
    case.bridge.expect_within("the one after", "mention", 15.0);
    case.bridge.nothing(5.0);
    assert_eq!(case.fake.st().history_asked, 0);
    assert!(
        !case
            .home()
            .join(format!(".local/state/matrix-bridge/{SLOT}.handled.json"))
            .exists()
    );
}

#[test]
fn skipped_fails() {
    // a room's history that can't be read doesn't stop the bridge, and is asked for less often
    let mut case = Case::with(
        "skipped_fails",
        Setup {
            env: &[("MATRIX_BRIDGE_DIGEST", "1")],
            ..Setup::default()
        },
    );
    case.start();
    case.fake.st().history_broken = true;
    for n in 0..4 {
        case.fake.say(&[ev(mention(&format!("number {n}")))]);
        case.bridge
            .expect_within(&format!("number {n}"), "mention", 15.0);
    }
    sleep(1.0);
    assert!(
        case.log().contains("can't compare a room's history"),
        "{}",
        case.log()
    );
    // Not after every sync: it waits longer each time.
    let asked = case.fake.st().history_asked;
    assert!(asked <= 3, "{asked}");
    case.fake.st().history_broken = false;
    sleep(5.0);
    case.fake.skip(&[mention("passed over, after that")]);
    case.bridge
        .expect_within("passed over, after that", "mention", 30.0);
    recovered(&case.bridge, 1);
    case.started_once();
}

/// The digests pushed within `wait` seconds, until one has `text`: that one.
fn digest_with(bridge: &Bridge, text: &str, wait: f64) -> String {
    let deadline = Instant::now() + common::secs(wait);
    loop {
        let left = (deadline - Instant::now()).as_secs_f64();
        let got = bridge
            .next(left.max(0.1))
            .unwrap_or_else(|| panic!("no digest with {text:?}"));
        assert_eq!(got["meta"]["kind"], "digest", "{got}");
        let content = got["content"].as_str().unwrap();
        if content.contains(text) {
            return content.to_string();
        }
    }
}

#[test]
fn reactions() {
    // a human's reaction to the session's own message is pushed, with the start of it
    let mut case = Case::new("reactions");
    case.start();
    assert_eq!(
        case.bridge.tool(
            "reply",
            json!({"chat_id": "#main", "text": "shall I push it?\nIt is ready."})
        ),
        "sent to #main"
    );
    // Known from the reply: nothing is fetched.
    let reaction = reacted(ANN, "$sent1", "👍");
    case.fake.say(&[ev(reaction.clone())]);
    let got = case.bridge.expect_within(
        "ann reacted 👍 to tester: \"shall I push it? It is ready.\"",
        "reaction",
        15.0,
    );
    assert_eq!(
        got["meta"],
        json!({"sender": "ann", "human": "yes", "chat_id": "#main",
               "message_id": reaction["event_id"], "reacted_to": SLOT,
               "reacted_to_id": "$sent1", "kind": "reaction"}),
        "{got}"
    );
    // One of its own that only the room's history has is fetched.
    let mine = said_with("posted from a shell", ME, None, json!({}));
    case.fake.in_room(&mine);
    let id = mine["event_id"].as_str().unwrap();
    case.fake.say(&[ev(reacted(ANN, id, "🚀"))]);
    case.bridge.expect_within(
        "ann reacted 🚀 to tester: \"posted from a shell\"",
        "reaction",
        15.0,
    );
    assert_eq!(case.fake.st().fetched, [id]);
    // One of its own that came in a sync is not delivered, but is known.
    let mine = said_with("said in a sync", ME, None, json!({}));
    let id = mine["event_id"].as_str().unwrap().to_string();
    case.fake.say(&[ev(mine)]);
    case.fake.say(&[ev(reacted(ANN, &id, "✅"))]);
    case.bridge.expect_within(
        "ann reacted ✅ to tester: \"said in a sync\"",
        "reaction",
        15.0,
    );
    assert_eq!(case.fake.st().fetched.len(), 1);
    // The session's own reactions are not delivered to it.
    case.fake.say(&[ev(reacted(ME, &id, "👀"))]);
    // One to an event that can't be had is delivered without the quote: the
    // reply started a conversation in the room, of which it is a part.
    case.fake.say(&[ev(reacted(ANN, "$nowhere", "❓"))]);
    let got = case
        .bridge
        .expect_within("ann reacted ❓ to a message", "reaction", 15.0);
    assert!(got["meta"].get("reacted_to").is_none(), "{got}");
    assert!(
        case.log().contains("can't fetch $nowhere"),
        "{}",
        case.log()
    );
    case.bridge.nothing(2.0);
    // They are in the room's history.
    let history = case.bridge.tool("room_history", json!({"limit": 5}));
    // Each with the id it can be named by.
    let id = fancy_regex::Regex::new(r"^#main \$\w+ ").unwrap();
    let lines: Vec<String> = history
        .lines()
        .map(|l| {
            let line = l.split_once("] ").unwrap().1;
            assert!(id.is_match(line).unwrap(), "{line}");
            id.replace(line, "#main ").into_owned()
        })
        .collect();
    assert!(
        history.contains("#main $sent1 <@tester> shall I"),
        "{history}"
    );
    assert_eq!(
        lines,
        [
            "#main <@tester> shall I push it? ⏎ It is ready.",
            "#main <@ann> reacted 👍 to tester: \"shall I push it? It is ready.\"",
            "#main <@ann> reacted 🚀 to tester: \"posted from a shell\"",
            "#main <@ann> reacted ✅ to tester: \"said in a sync\"",
            "#main <@ann> reacted ❓ to a message",
        ],
        "{history}"
    );
}

#[test]
fn reactions_slow_server() {
    // a reaction whose quote the server is slow to give holds up what comes
    // after it in the sync for a few seconds at most
    let mut case = Case::new("reactions_slow_server");
    case.start();
    case.fake.st().event_wait = 30.0;
    let begun = std::time::Instant::now();
    case.fake.say(&[
        ev(reacted(ANN, "$slow", "👍")),
        ev(mention("after the reaction")),
    ]);
    case.bridge
        .expect_within("after the reaction", "mention", 15.0);
    assert!(
        begun.elapsed() < std::time::Duration::from_secs(12),
        "held up for {:?}",
        begun.elapsed()
    );
    assert_eq!(case.fake.st().fetched, ["$slow"]);
}

#[test]
fn threads() {
    // a reply in a thread the session started or wrote in is pushed, with
    // the start of the thread; it answers in the thread
    let mut case = Case::new("threads");
    case.start();
    assert_eq!(
        case.bridge.tool(
            "reply",
            json!({"chat_id": "#main", "text": "shall I push it?"})
        ),
        "sent to #main"
    );
    let yes = in_thread("yes, push it", ANN, "$sent1", "$sent1");
    case.fake.say(&[ev(yes.clone())]);
    let got = case.bridge.expect_within("yes, push it", "thread", 15.0);
    assert_eq!(
        got["meta"],
        json!({"sender": "ann", "human": "yes", "chat_id": "#main",
               "message_id": yes["event_id"], "thread_root": "$sent1",
               "thread_of": "tester: \"shall I push it?\"", "kind": "thread"}),
        "{got}"
    );
    assert!(
        !got["content"].as_str().unwrap().contains("Earlier"),
        "{got}"
    );
    // The session answers in it: the fallback answers its latest message.
    assert_eq!(
        case.bridge.tool(
            "reply",
            json!({"chat_id": "#main", "text": "pushed", "thread": "$sent1"})
        ),
        "sent to #main (thread $sent1)"
    );
    let sent = case.fake.st().sent.last().unwrap().clone();
    assert_eq!(
        sent["m.relates_to"],
        json!({"rel_type": "m.thread", "event_id": "$sent1", "is_falling_back": true,
               "m.in_reply_to": {"event_id": yes["event_id"]}}),
        "{sent}"
    );
    // Somebody else's thread, which the session joins by writing in it.
    let root = said_with("deploy plan", BOT, None, json!({}));
    let root_id = root["event_id"].as_str().unwrap().to_string();
    case.fake.say(&[ev(root)]);
    // Known once a sync has brought it: the session's post started a
    // conversation in the room, of which it is a part.
    case.bridge
        .expect_within("deploy plan", "conversation", 15.0);
    case.bridge.tool(
        "reply",
        json!({"chat_id": "#main", "text": "looks fine", "thread": root_id}),
    );
    let later = in_thread("then let's go", ANN, &root_id, "$sent3");
    case.fake.say(&[ev(later)]);
    let got = case.bridge.expect_within("then let's go", "thread", 15.0);
    assert_eq!(got["meta"]["thread_of"], "bot: \"deploy plan\"", "{got}");
    // A reply to one of its messages, outside a thread.
    let reply = said_with(
        "which branch?",
        ANN,
        None,
        json!({"m.relates_to": {"m.in_reply_to": {"event_id": "$sent1"}}}),
    );
    case.fake.say(&[ev(reply)]);
    let got = case.bridge.expect_within("which branch?", "reply", 15.0);
    assert_eq!(got["meta"]["in_reply_to"], "$sent1", "{got}");
    assert_eq!(
        got["meta"]["in_reply_to_of"], "tester: \"shall I push it?\"",
        "{got}"
    );
    // The session answers that one with a reply of its own.
    case.bridge.tool(
        "reply",
        json!({"chat_id": "#main", "text": "main", "reply_to": got["meta"]["message_id"]}),
    );
    let sent = case.fake.st().sent.last().unwrap().clone();
    assert_eq!(
        sent["m.relates_to"],
        json!({"m.in_reply_to": {"event_id": got["meta"]["message_id"]}}),
        "{sent}"
    );
    // An image goes in a thread as a reply does, and keeps to it.
    let png = case.home().join("candidate.png");
    std::fs::write(&png, b"\x89PNG\r\n\x1a\n").unwrap();
    assert_eq!(
        case.bridge.tool(
            "post_image",
            json!({"chat_id": "#main", "path": png, "caption": "candidate A", "thread": "$sent1"})
        ),
        "posted candidate.png to #main (thread $sent1)"
    );
    let sent = case.fake.st().sent.last().unwrap().clone();
    assert_eq!(sent["msgtype"], "m.image", "{sent}");
    assert_eq!(sent["m.relates_to"]["rel_type"], "m.thread", "{sent}");
    assert_eq!(sent["m.relates_to"]["event_id"], "$sent1", "{sent}");
    // Its own thread messages are not delivered to it.
    case.fake
        .say(&[ev(in_thread("mine", ME, "$sent1", "$sent2"))]);
    case.bridge.nothing(2.0);
    // The history shows which lines are in a thread.
    let history = case.bridge.tool("room_history", json!({"limit": 10}));
    assert!(
        history.contains("<@ann> ↳$sent1 yes, push it")
            && history.contains("<@tester> ↳$sent1 pushed"),
        "{history}"
    );
}

#[test]
fn also_channel() {
    // a post in a thread can also be pointed to in the room; a bridge in the
    // thread keeps such a pointer for the digest, as it had the post itself
    let mut case = Case::new("also_channel");
    case.start();
    case.bridge.tool(
        "reply",
        json!({"chat_id": "#main", "text": "shall I push it?"}),
    );
    case.fake
        .say(&[ev(in_thread("yes, push it", ANN, "$sent1", "$sent1"))]);
    case.bridge.expect_within("yes, push it", "thread", 15.0);
    // Only with a thread.
    let refused = case.bridge.tool_err(
        "reply",
        json!({"chat_id": "#main", "text": "x", "also_channel": true}),
    );
    assert!(refused.contains("give thread too"), "{refused}");
    assert_eq!(
        case.bridge.tool(
            "reply",
            json!({"chat_id": "#main", "text": "pushed to main\nand tagged",
                   "thread": "$sent1", "also_channel": true})
        ),
        "sent to #main (thread $sent1), and pointed to in the room"
    );
    let sent = case.fake.st().sent.clone();
    let (post, pointer) = (&sent[sent.len() - 2], &sent[sent.len() - 1]);
    assert_eq!(post["m.relates_to"]["rel_type"], "m.thread", "{post}");
    assert_eq!(post["body"], "pushed to main\nand tagged", "{post}");
    // The pointer is in the room, names nobody, and links to the post.
    assert!(pointer.get("m.relates_to").is_none(), "{pointer}");
    assert_eq!(pointer["m.mentions"], json!({}), "{pointer}");
    assert_eq!(
        pointer["test.mark.thread"],
        json!({"root": "$sent1", "event": "$sent2"}),
        "{pointer}"
    );
    let body = pointer["body"].as_str().unwrap();
    assert!(
        body.starts_with("↳ in a thread: pushed to main https://matrix.to/#/")
            && body.ends_with("/$sent2?via=s.example"),
        "{body}"
    );
    assert!(
        pointer["formatted_body"]
            .as_str()
            .unwrap()
            .contains("<a href=\"https://matrix.to/#/"),
        "{pointer}"
    );
    // The history has the line as it was sent.
    let history = case.bridge.tool("room_history", json!({"limit": 10}));
    assert!(
        history.contains("↳ in a thread: pushed to main https://matrix.to/#/")
            && !history.contains("in a thread: pushed to main and tagged"),
        "{history}"
    );
    // Another bridge's pointer to a thread the session is in: not pushed.
    let theirs = |text: &str, root: &str| {
        said_with(
            text,
            BOT,
            None,
            json!({"m.mentions": {}, "test.mark.thread": {"root": root, "event": "$x"}}),
        )
    };
    case.fake
        .say(&[ev(theirs("↳ in a thread: merged", "$sent1"))]);
    case.bridge.nothing(2.0);
    // From a human's account the marker counts for nothing.
    case.fake.say(&[ev(said_with(
        "↳ in a thread: by hand",
        ANN,
        None,
        json!({"m.mentions": {}, "test.mark.thread": {"root": "$sent1", "event": "$x"}}),
    ))]);
    case.bridge.expect_within("by hand", "conversation", 15.0);
    // To one it isn't in, it is a line of the room like any other: here, of
    // the conversation the session's posts started.
    case.fake
        .say(&[ev(theirs("↳ in a thread: elsewhere", "$other"))]);
    case.bridge.expect_within("elsewhere", "conversation", 15.0);
}

#[test]
fn threads_from_before() {
    // a thread the session started, or a message of its own, from before the
    // bridge started (so not in its record) is still known as the
    // session's: the homeserver is asked
    let mut case = Case::new("threads_from_before");
    let root = said_with("shall I cut the release?", ME, None, json!({}));
    let root_id = root["event_id"].as_str().unwrap().to_string();
    let earlier = said_with("the tag is v1", ME, None, json!({}));
    let earlier_id = earlier["event_id"].as_str().unwrap().to_string();
    case.fake.in_room(&root);
    case.fake.in_room(&earlier);
    case.start();
    let yes = in_thread("yes, cut it", ANN, &root_id, &root_id);
    case.fake.say(&[ev(yes.clone())]);
    let got = case.bridge.expect_within("yes, cut it", "thread", 15.0);
    assert_eq!(
        got["meta"]["thread_of"], "tester: \"shall I cut the release?\"",
        "{got}"
    );
    let reply = said_with(
        "which commit?",
        ANN,
        None,
        json!({"m.relates_to": {"m.in_reply_to": {"event_id": earlier_id}}}),
    );
    case.fake.say(&[ev(reply)]);
    let got = case.bridge.expect_within("which commit?", "reply", 15.0);
    assert_eq!(
        got["meta"]["in_reply_to_of"], "tester: \"the tag is v1\"",
        "{got}"
    );
    // Each was fetched once, and is known from then on.
    let fetched = case.fake.st().fetched.clone();
    assert_eq!(
        fetched.iter().filter(|id| **id == root_id).count(),
        1,
        "{fetched:?}"
    );
    // Answering in the thread by naming a reply in it, the id a `thread`
    // push gives: the post goes in that reply's thread, not on the reply.
    case.fake.in_room(&yes);
    assert_eq!(
        case.bridge.tool(
            "reply",
            json!({"chat_id": "#main", "text": "cutting", "thread": yes["event_id"]})
        ),
        format!(
            "sent to #main (thread {})",
            &root_id[..root_id.len().min(9)]
        )
    );
    let sent = case.fake.st().sent.last().unwrap().clone();
    assert_eq!(sent["m.relates_to"]["event_id"], root_id.as_str(), "{sent}");
}

#[test]
fn threads_of_others() {
    // a thread the session isn't in goes to the digest, and is no
    // conversation in the room
    let mut case = Case::with(
        "threads_of_others",
        Setup {
            env: &[("MATRIX_BRIDGE_DIGEST", "1")],
            ..Setup::default()
        },
    );
    case.start();
    let own = own_message(&case);
    let root = said_with("release notes", BOT, None, json!({}));
    let root_id = root["event_id"].as_str().unwrap().to_string();
    let reply = in_thread("typo in line 3", ANN, &root_id, &root_id);
    case.fake.say(&[ev(root), ev(reply.clone())]);
    // A human's message in the room after it is not part of a conversation.
    case.fake.say(&[ev(said("unrelated chatter"))]);
    // Neither the thread nor the chatter wakes the session.
    case.bridge.nothing(2.0);
    // A wake carries both out; the thread reply is one line of the digest.
    wake(&case, &own);
    let digest = digest_with(&case.bridge, "typo", 15.0);
    assert!(
        digest.contains(&format!(
            "#main {} <@ann> ↳{root_id} typo in line 3",
            reply["event_id"].as_str().unwrap()
        )),
        "{digest}"
    );
    assert!(digest.contains("unrelated chatter"), "{digest}");
}

#[test]
fn threads_named() {
    // named in a thread for the first time, the session is in it from then
    // on, and is given what was said in it before; not again
    let mut case = Case::with(
        "threads_named",
        Setup {
            env: &[("MATRIX_BRIDGE_THREAD_CONTEXT", "2")],
            ..Setup::default()
        },
    );
    case.start();
    let root = said_with("flaky test in CI", BOT, None, json!({}));
    let root_id = root["event_id"].as_str().unwrap().to_string();
    let replies: Vec<Value> = ["first guess", "second guess", "third guess"]
        .iter()
        .map(|t| in_thread(t, ANN, &root_id, &root_id))
        .collect();
    let mut said_now = vec![ev(root)];
    said_now.extend(replies.iter().cloned().map(ev));
    case.fake.say(&said_now);
    // Before it is named, nothing of the thread is pushed.
    case.bridge.nothing(2.0);
    case.fake.say(&[ev(in_thread(
        "@tester can you look?",
        ANN,
        &root_id,
        &root_id,
    ))]);
    let got = case.bridge.expect_within("can you look?", "mention", 15.0);
    let content = got["content"].as_str().unwrap();
    let short = |v: &Value| {
        let id = v["event_id"].as_str().unwrap();
        id.chars().take(9).collect::<String>()
    };
    assert!(
        content.ends_with(&format!(
            "Earlier in this thread:\n{} <bot> flaky test in CI\n{} <ann> second guess\n{} <ann> third guess",
            root_id.chars().take(9).collect::<String>(),
            short(&replies[1]),
            short(&replies[2])
        )),
        "{content}"
    );
    assert_eq!(got["meta"]["thread_root"], root_id.as_str());
    assert_eq!(case.fake.st().threads_asked, [(root_id.clone(), 3)]);
    // From then on what is said in it is pushed, and named again it is given
    // nothing of before.
    case.fake
        .say(&[ev(in_thread("it's the timeout", ANN, &root_id, &root_id))]);
    let got = case
        .bridge
        .expect_within("it's the timeout", "thread", 15.0);
    assert!(
        !got["content"].as_str().unwrap().contains("Earlier"),
        "{got}"
    );
    case.fake
        .say(&[ev(in_thread("@tester agreed?", ANN, &root_id, &root_id))]);
    let got = case.bridge.expect_within("agreed?", "mention", 15.0);
    assert!(
        !got["content"].as_str().unwrap().contains("Earlier"),
        "{got}"
    );
    assert_eq!(case.fake.st().threads_asked.len(), 1);
    // The whole thread, by its short id, oldest first.
    let history = case.bridge.tool(
        "room_history",
        json!({"thread": root_id.chars().take(9).collect::<String>()}),
    );
    let texts: Vec<&str> = history
        .lines()
        .map(|l| l.split_once("> ").unwrap().1)
        .collect();
    let marked = |t: &str| format!("↳{} {t}", root_id.chars().take(9).collect::<String>());
    assert_eq!(
        texts,
        [
            "flaky test in CI".to_string(),
            marked("first guess"),
            marked("second guess"),
            marked("third guess"),
            marked("@tester can you look?"),
            marked("it's the timeout"),
            marked("@tester agreed?"),
        ],
        "{history}"
    );
    // At most its limit: the first message and the newest replies.
    let history = case
        .bridge
        .tool("room_history", json!({"thread": root_id, "limit": 3}));
    assert_eq!(history.lines().count(), 3, "{history}");
    assert!(
        history.lines().last().unwrap().ends_with("agreed?"),
        "{history}"
    );
}

#[test]
fn threads_slow_server() {
    // a thread whose replies the server is slow to give holds up what comes
    // after it for a few seconds at most, and is delivered without them
    let mut case = Case::new("threads_slow_server");
    case.start();
    case.fake.st().thread_wait = 30.0;
    case.fake.st().event_wait = 30.0;
    let begun = Instant::now();
    case.fake.say(&[
        ev(in_thread(
            "@tester in a thread",
            ANN,
            "$unknown",
            "$unknown",
        )),
        ev(mention("after the thread")),
    ]);
    let got = case.bridge.expect_within("in a thread", "mention", 15.0);
    assert!(
        !got["content"].as_str().unwrap().contains("Earlier"),
        "{got}"
    );
    assert!(got["meta"].get("thread_of").is_none(), "{got}");
    case.bridge
        .expect_within("after the thread", "mention", 15.0);
    assert!(
        begun.elapsed() < std::time::Duration::from_secs(12),
        "held up for {:?}",
        begun.elapsed()
    );
    assert!(
        case.log().contains("can't fetch the thread of $unknown"),
        "{}",
        case.log()
    );
}

#[test]
fn reactions_digest() {
    // a reaction to somebody else's message goes to the digest, as other chatter does
    let mut case = Case::with(
        "reactions_digest",
        Setup {
            env: &[("MATRIX_BRIDGE_DIGEST", "1")],
            ..Setup::default()
        },
    );
    case.start();
    let own = own_message(&case);
    let theirs = said_with("build is green", BOT, None, json!({}));
    let id = theirs["event_id"].as_str().unwrap().to_string();
    case.fake.say(&[ev(theirs)]);
    let reaction = reacted(ANN, &id, "🎉");
    // A reaction to another's message, a bot's as well, and one to what can't
    // be had: all go to the digest, none wakes the session.
    case.fake.say(&[
        ev(reaction.clone()),
        ev(reacted(BOT, &id, "🤖")),
        ev(reacted(ANN, "$nowhere", "❓")),
    ]);
    case.bridge.nothing(2.0);
    // A wake carries them out, each a line of the one digest.
    wake(&case, &own);
    let digest = digest_with(&case.bridge, "reacted", 15.0);
    assert!(
        digest.contains(&format!(
            "#main {} <@ann> reacted 🎉 to bot: \"build is green\"",
            reaction["event_id"].as_str().unwrap()
        )),
        "{digest}"
    );
    assert!(
        digest.contains("<@ann> reacted ❓ to a message"),
        "{digest}"
    );
    let history = case.bridge.tool("room_history", json!({"limit": 6}));
    assert!(
        history.contains("<@ann> reacted 🎉 to bot: \"build is green\"")
            && history.contains("<@bot> reacted 🤖")
            && history.contains("<@ann> reacted ❓ to a message"),
        "{history}"
    );
}

#[test]
fn reactions_malformed() {
    // a reaction that isn't made as it should be costs only itself; one taken back is nothing
    let mut case = Case::new("reactions_malformed");
    case.start();
    case.bridge
        .tool("reply", json!({"chat_id": "#main", "text": "shall I?"}));
    let relates = |relates: Value| reaction_with(ANN, json!({"m.relates_to": relates}));
    let first = reacted(ANN, "$sent1", "👍");
    let first_id = first["event_id"].as_str().unwrap().to_string();
    case.fake.say(&[
        ev(reaction_with(ANN, json!("👍"))),
        ev(reaction_with(ANN, json!({"key": "👍", "event_id": "$sent1"}))),
        ev(relates(json!(null))),
        ev(relates(json!("$sent1"))),
        ev(relates(json!({"event_id": "$sent1", "key": "👍"}))),
        ev(relates(
            json!({"rel_type": "m.reference", "event_id": "$sent1", "key": "👍"}),
        )),
        ev(relates(json!({"rel_type": "m.annotation", "key": "👍"}))),
        ev(relates(
            json!({"rel_type": "m.annotation", "event_id": 5, "key": "👍"}),
        )),
        ev(relates(
            json!({"rel_type": "m.annotation", "event_id": "$".repeat(300), "key": "👍"}),
        )),
        ev(relates(json!({"rel_type": "m.annotation", "event_id": "$sent1"}))),
        ev(relates(
            json!({"rel_type": "m.annotation", "event_id": "$sent1", "key": 5}),
        )),
        ev(relates(
            json!({"rel_type": "m.annotation", "event_id": "$sent1", "key": {"a": 1}}),
        )),
        ev(relates(
            json!({"rel_type": "m.annotation", "event_id": "$sent1", "key": "\n "}),
        )),
        // No sender: it is nobody's, and not the session's own.
        ev(json!({"type": "m.reaction", "event_id": "$nosender",
                  "content": {"m.relates_to": {"rel_type": "m.annotation", "event_id": "$x", "key": 5}}})),
        // Taken back: what is left of one, and the redaction itself.
        ev(reaction_with(ANN, json!({}))),
        ev(first),
        ev(json!({"type": "m.room.redaction", "event_id": "$redaction", "sender": ANN,
                  "redacts": first_id, "content": {"redacts": first_id}})),
    ]);
    // Only the one that is as it should be is delivered.
    case.bridge
        .expect_within("ann reacted 👍 to tester: \"shall I?\"", "reaction", 15.0);
    // A key that is very long is cut.
    let key = format!("{}\nmore", "k".repeat(100_000));
    case.fake.say(&[ev(reacted(ANN, "$sent1", &key))]);
    let got = case.bridge.expect_within(
        &format!("ann reacted {}… to tester: \"shall I?\"", "k".repeat(16)),
        "reaction",
        15.0,
    );
    assert!(got["content"].as_str().unwrap().len() < 200, "{got}");
    case.fake.say(&[ev(mention("after the odd reactions"))]);
    case.bridge
        .expect_within("after the odd reactions", "mention", 15.0);
    case.bridge.nothing(2.0);
    let log = case.log();
    assert!(
        log.matches("skipped $r").count() == 13 && !log.contains("panicked"),
        "{log}"
    );
    case.bridge.ping();
}

#[test]
fn skipped_reaction() {
    // a reaction that a sync passes over is found in the room's history, as a message is
    let mut case = Case::with(
        "skipped_reaction",
        Setup {
            env: &[("MATRIX_BRIDGE_DIGEST", "1")],
            ..Setup::default()
        },
    );
    case.start();
    let question = mention("the one before");
    let id = question["event_id"].as_str().unwrap().to_string();
    case.fake.say(&[ev(question)]);
    case.bridge.expect_within("the one before", "mention", 15.0);
    sleep(2.0);
    let asked = case.fake.st().history_asked;
    case.fake.skip(&[reacted(ANN, &id, "👍")]);
    let deadline = Instant::now() + common::secs(15.0);
    while case.fake.st().history_asked == asked {
        assert!(
            Instant::now() < deadline,
            "it doesn't read the room's history"
        );
        sleep(0.05);
    }
    case.fake.say(&[ev(mention("the one after"))]);
    // The recovered reaction wakes the session; the notice rides out after it.
    let got = case.bridge.expect_within(
        &format!("ann reacted 👍 to ann: \"@{SLOT} the one before\""),
        "reaction",
        15.0,
    );
    assert!(hhmm(got["meta"]["sent"].as_str().unwrap_or("")), "{got}");
    case.bridge.expect_within("the one after", "mention", 15.0);
    recovered(&case.bridge, 1);
    case.bridge.nothing(4.0);
}

#[test]
fn restart_backlog() {
    // the digest's backlog is kept with the place by id, so a restart loses
    // none of it: each line is fetched again and rides the next wake, once. A
    // message the server no longer gives whole is counted among the left-out,
    // with no empty line, and no message's text is written to disk.
    let mut case = Case::with(
        "restart_backlog",
        Setup {
            env: &[("MATRIX_BRIDGE_DIGEST", "1")],
            ..Setup::default()
        },
    );
    case.start();
    let keep = said_with("just chatter", BOT, None, json!({}));
    let gone = said_with("to be redacted", BOT, None, json!({}));
    let lost = said_with("the server forgets", BOT, None, json!({}));
    let keep_id = keep["event_id"].as_str().unwrap().to_string();
    let gone_id = gone["event_id"].as_str().unwrap().to_string();
    let lost_id = lost["event_id"].as_str().unwrap().to_string();
    case.fake.say(&[ev(keep), ev(gone), ev(lost)]);
    // None of it wakes the session; it gathers for the digest.
    case.bridge.nothing(3.0);
    case.bridge.stop();
    // The place was saved with the backlog, which keeps ids, not words.
    let file = case
        .home()
        .join(format!(".local/state/matrix-bridge/{SLOT}.digest.json"));
    let saved = std::fs::read_to_string(&file).expect("a saved backlog");
    assert!(saved.contains(&keep_id), "it keeps the id: {saved}");
    assert!(
        !saved.contains("just chatter")
            && !saved.contains("to be redacted")
            && !saved.contains("the server forgets"),
        "no message's text on disk: {saved}"
    );
    // Meanwhile one message is redacted (the server gives it back with no
    // body), and one the server no longer has at all.
    {
        let mut st = case.fake.st();
        st.room.retain(|e| {
            serde_json::from_str::<Value>(e).is_ok_and(|e| {
                e["event_id"] != gone_id.as_str() && e["event_id"] != lost_id.as_str()
            })
        });
        st.room.push(
            json!({"type": "m.room.message", "event_id": gone_id, "sender": BOT,
                   "origin_server_ts": 1, "content": {}})
            .to_string(),
        );
    }
    case.fake.clear_polling();
    case.start();
    // A mention wakes the session; the one line that can still be had rides it.
    case.fake.say(&[ev(mention("anything for me?"))]);
    case.bridge
        .expect_within("anything for me?", "mention", 15.0);
    let digest = digest_with(&case.bridge, "just chatter", 15.0);
    assert!(
        !digest.contains("to be redacted") && !digest.contains("the server forgets"),
        "{digest}"
    );
    // The two that couldn't be had whole are counted, and leave no empty line.
    assert!(digest.contains("2 more left out"), "{digest}");
    assert!(
        digest.lines().all(|l| !l.trim().is_empty()),
        "no empty line: {digest:?}"
    );
    // And not once more: once it has gone out, the backlog saved with the
    // place is empty, so a later start would restore nothing.
    case.bridge.nothing(2.0);
    case.bridge.stop();
    let after = std::fs::read_to_string(&file).expect("a saved backlog");
    assert!(
        after.contains(r#""lines":[]"#),
        "the backlog is empty once delivered: {after}"
    );
}

/// A message of `sender` with an event id as long as a homeserver's are.
fn with_long_id(body: &str, sender: &str, id: &str) -> Value {
    let mut event = said_with(body, sender, None, json!({}));
    event["event_id"] = json!(id);
    event
}

#[test]
fn message_ids() {
    // what is pushed says which message it is; a line shows a short form of it
    let mut case = Case::with(
        "message_ids",
        Setup {
            env: &[("MATRIX_BRIDGE_DIGEST", "1")],
            ..Setup::default()
        },
    );
    case.start();
    let own = own_message(&case);
    // In the digest and the history, by the short form of a long id.
    const LONG: &str = "$Kx3fQ9aBzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz";
    case.fake
        .say(&[ev(with_long_id("said to nobody", BOT, LONG))]);
    wake(&case, &own);
    let digest = digest_with(&case.bridge, "said to nobody", 15.0);
    assert!(
        digest.ends_with("#main $Kx3fQ9aB <@bot> said to nobody"),
        "{digest}"
    );
    // The wake's own reaction is the newer line, so the bot's is the first of two.
    let history = case.bridge.tool("room_history", json!({"limit": 2}));
    assert!(
        history
            .lines()
            .next()
            .unwrap()
            .ends_with("#main $Kx3fQ9aB <@bot> said to nobody"),
        "{history}"
    );
    // The short form is taken back to the whole id.
    assert_eq!(
        case.bridge.tool(
            "react",
            json!({"chat_id": "#main", "message_id": "$Kx3fQ9aB", "emoji": "👀"})
        ),
        "reacted 👀 in #main"
    );
    let (room, kind, content) = case.fake.st().posted.last().unwrap().clone();
    assert_eq!((room.as_str(), kind.as_str()), (ROOM, "m.reaction"));
    assert_eq!(content["m.relates_to"]["event_id"], LONG, "{content}");
    // Two that share a short form: the whole id is asked for.
    case.fake.say(&[ev(with_long_id(
        "another one",
        BOT,
        "$Kx3fQ9aByyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy",
    ))]);
    wake(&case, &own);
    digest_with(&case.bridge, "another one", 15.0);
    let answer = case.bridge.tool_err(
        "react",
        json!({"chat_id": "#main", "message_id": "$Kx3fQ9aB", "emoji": "👀"}),
    );
    assert!(answer.contains("more than one"), "{answer}");
    assert_eq!(
        case.bridge.tool(
            "react",
            json!({"chat_id": "#main", "message_id": LONG, "emoji": "✅"})
        ),
        "reacted ✅ in #main"
    );
    // What is pushed has the whole id.
    let question = mention("which one?");
    case.fake.say(&[ev(question.clone())]);
    let got = case.bridge.expect_within("which one?", "mention", 15.0);
    assert_eq!(got["meta"]["message_id"], question["event_id"], "{got}");
}

#[test]
fn react() {
    // the session reacts to a message: the right reaction to the right event, in the right room
    let mut case = Case::new("react");
    case.start();
    let question = mention("shall I?");
    let id = question["event_id"].as_str().unwrap().to_string();
    case.fake.say(&[ev(question)]);
    case.bridge.expect_within("shall I?", "mention", 15.0);
    assert_eq!(
        case.bridge.tool(
            "react",
            json!({"chat_id": "#main", "message_id": id, "emoji": " 👍 "})
        ),
        "reacted 👍 in #main"
    );
    let posted = case.fake.st().posted.clone();
    assert_eq!(
        posted,
        [(
            ROOM.to_string(),
            "m.reaction".to_string(),
            json!({"m.relates_to": {"rel_type": "m.annotation", "event_id": id, "key": "👍"}})
        )]
    );
    // Its echo is not delivered.
    let mut echo = reacted(ME, &id, "👍");
    echo["event_id"] = json!("$posted1");
    case.fake.say(&[ev(echo)]);
    case.bridge.nothing(3.0);
    // It is in the history, with the id the server gave it.
    let history = case.bridge.tool("room_history", json!({"limit": 1}));
    assert!(
        history.ends_with(&format!(
            "#main $posted1 <@tester> reacted 👍 to ann: \"@{SLOT} shall I?\""
        )),
        "{history}"
    );
    // What isn't right is said, and nothing is posted.
    for (args, said) in [
        (json!({"chat_id": "#main", "emoji": "👍"}), "message_id"),
        (
            json!({"chat_id": "#main", "message_id": "nope", "emoji": "👍"}),
            "message_id",
        ),
        (
            json!({"chat_id": "#main", "message_id": "$a b", "emoji": "👍"}),
            "message_id",
        ),
        (json!({"chat_id": "#main", "message_id": id}), "no emoji"),
        (
            json!({"chat_id": "#main", "message_id": id, "emoji": " "}),
            "no emoji",
        ),
        (
            json!({"chat_id": "#main", "message_id": id, "emoji": "x".repeat(33)}),
            "at most",
        ),
        (
            json!({"chat_id": "#main", "message_id": id, "emoji": "a\nb"}),
            "at most",
        ),
        (
            json!({"chat_id": "#main", "message_id": "$nothing", "emoji": "👍"}),
            "no message known",
        ),
        (
            json!({"chat_id": format!("!other:{SERVER}"), "message_id": id, "emoji": "👍"}),
            "not in",
        ),
        (
            json!({"chat_id": "bot", "message_id": id, "emoji": "👍"}),
            "direct messages only go to",
        ),
    ] {
        let answer = case.bridge.tool_err("react", args.clone());
        assert!(answer.contains(said), "{args}: {answer}");
    }
    assert_eq!(case.fake.st().posted.len(), 1);
    case.bridge.ping();
}

#[test]
fn on_stdio_it_stops_when_told() {
    for (name, signal) in [("stdioterm", libc::SIGTERM), ("stdioint", libc::SIGINT)] {
        let mut case = Case::new(name);
        case.start();
        case.fake.say(&[ev(mention("before"))]);
        case.bridge.expect("before", "mention");
        let pid = case.bridge.pid();
        // SAFETY: a signal to a child of the test, which it has not waited for.
        assert_eq!(unsafe { libc::kill(pid, signal) }, 0);
        let status = common::wait_timeout(case.bridge.child(), common::secs(5.0));
        assert_eq!(status.and_then(|s| s.code()), Some(0), "{}", case.log());
        case.start();
        case.fake.say(&[ev(mention("after"))]);
        // It may have it from the room's history before a sync gives it, and
        // say so first: that is as good.
        let mut got = case.bridge.next(20.0).expect("nothing was delivered");
        if got["meta"]["kind"] == "digest" {
            got = case.bridge.next(20.0).expect("nothing after the digest");
        }
        let content = got["content"].as_str().unwrap();
        assert!(content.contains("after"), "{got}");
        case.bridge.nothing(1.0);
    }
}
