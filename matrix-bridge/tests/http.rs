//! `matrix-bridge http`: MCP over HTTP, for a session elsewhere. Against the
//! fake homeserver.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::os::unix::fs::symlink;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};

use serde_json::{Value, json};

use common::fake::*;
use common::{BRIDGE, Scratch, secs, sleep, spare_port, until, wait_timeout};

struct Case {
    child: Child,
    port: u16,
    fake: Fake,
    home: Scratch,
}

/// A session's stream, read until it is dropped.
struct Events {
    socket: TcpStream,
    /// The id of each event, and what was pushed.
    got: Receiver<(String, Value)>,
}

impl Drop for Events {
    fn drop(&mut self) {
        let _ = self.socket.shutdown(std::net::Shutdown::Both);
    }
}

impl Events {
    fn expect(&self, text: &str) -> String {
        let got = self.got.recv_timeout(secs(20.0));
        let (id, pushed) = got.unwrap_or_else(|_| panic!("{text:?} was not pushed"));
        let content = pushed["params"]["content"].as_str().unwrap_or_default();
        assert!(content.contains(text), "expected {text:?}, got {pushed}");
        assert_eq!(pushed["method"], "notifications/test/channel");
        id
    }

    fn nothing(&self, wait: f64) {
        if let Ok((_, got)) = self.got.recv_timeout(secs(wait)) {
            panic!("pushed, and should not have been: {got}");
        }
    }
}

fn started(home: &Scratch, log: &str) -> Child {
    let stderr = std::fs::File::create(home.path().join(log)).unwrap();
    Command::new(BRIDGE)
        .arg("http")
        .env_clear()
        .env("HOME", home.path())
        .env("XDG_RUNTIME_DIR", home.path())
        .env("MATRIX_BRIDGE_CONFIG", home.path().join("config.toml"))
        .env("MATRIX_BRIDGE_NICK", SLOT)
        .stdin(Stdio::null())
        .stderr(stderr)
        .spawn()
        .unwrap()
}

impl Case {
    fn new(name: &str, bridge: &str) -> Case {
        let (home, fake, port) = (Scratch::new(name), Fake::new(), spare_port());
        let config = format!(
            r##"
[homeserver]
url = "{url}"
server_name = "{SERVER}"
[people]
user = "ann"
[paths]
media = "{home}/shared"
[bridge]
channel = "test/channel"
mark = "test.mark"
default_room = "#main"
ack = 0
digest = 0
listen = "127.0.0.1:{port}"
allowed_hosts = ["bridge.example"]
{bridge}
[[rooms]]
alias = "main"
autojoin = true
"##,
            url = fake.url,
            home = home.path().display(),
        );
        std::fs::write(home.path().join("config.toml"), config).unwrap();
        std::fs::create_dir_all(home.path().join("shared")).unwrap();
        let creds = home.path().join(".config/matrix-bridge");
        std::fs::create_dir_all(&creds).unwrap();
        let login = json!({"user_id": ME, "access_token": "a-token", "device_id": "D"});
        std::fs::write(creds.join(format!("{SLOT}.json")), login.to_string()).unwrap();
        let child = started(&home, "bridge.log");
        let case = Case {
            child,
            port,
            fake,
            home,
        };
        case.is_up();
        case
    }

    fn is_up(&self) {
        assert!(self.fake.wait_polling(20.0), "it doesn't follow its rooms");
        let up = || TcpStream::connect(("127.0.0.1", self.port)).is_ok();
        until(20.0, || "it doesn't listen".into(), up);
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.home.path().join("bridge.log")).unwrap()
    }

    fn request(&self, method: &str) -> reqwest::blocking::RequestBuilder {
        let url = format!("http://127.0.0.1:{}/mcp", self.port);
        let client = reqwest::blocking::Client::new();
        client.request(method.parse().unwrap(), url)
    }

    fn post(&self, session: Option<&str>, message: Value) -> (u16, Value) {
        let mut request = self.request("POST").body(message.to_string());
        if let Some(session) = session {
            request = request.header("Mcp-Session-Id", session);
        }
        let answer = request.send().unwrap();
        let status = answer.status().as_u16();
        let text = answer.text().unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    /// What a tool answers, asked for without a session.
    fn tool(&self, name: &str, args: Value) -> String {
        let params = json!({"name": name, "arguments": args});
        let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params});
        let (status, answer) = self.post(None, call);
        assert_eq!(status, 200, "{answer}");
        let text = answer["result"]["content"][0]["text"].as_str();
        text.unwrap_or_else(|| panic!("{answer}")).to_string()
    }

    /// A new session, and the version of the protocol that it is told.
    fn session_of(&self, version: &str) -> (String, String) {
        let params = json!({"protocolVersion": version, "capabilities": {}});
        let begin = json!({"jsonrpc": "2.0", "id": "a", "method": "initialize", "params": params});
        let answer = self.request("POST").body(begin.to_string()).send().unwrap();
        let id = answer.headers()["mcp-session-id"]
            .to_str()
            .unwrap()
            .to_string();
        let said: Value = serde_json::from_str(&answer.text().unwrap()).unwrap();
        assert_eq!(said["id"], "a");
        let channel = &said["result"]["capabilities"]["experimental"]["test/channel"];
        assert!(channel.is_object(), "{said}");
        let version = said["result"]["protocolVersion"].as_str().unwrap();
        (id, version.to_string())
    }

    fn session(&self) -> String {
        self.session_of("2025-11-25").0
    }

    fn events(&self, session: &str, last: Option<&str>) -> Events {
        self.events_at("/mcp", session, last)
    }

    fn events_at(&self, url: &str, session: &str, last: Option<&str>) -> Events {
        let mut socket = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        let last = last.map_or(String::new(), |id| format!("Last-Event-ID: {id}\r\n"));
        write!(
            socket,
            "GET {url} HTTP/1.1\r\nHost: localhost\r\nMcp-Session-Id: {session}\r\n{last}\r\n"
        )
        .unwrap();
        let (tx, got) = channel();
        let mut lines = BufReader::new(socket.try_clone().unwrap()).lines();
        let status = lines.next().unwrap().unwrap();
        assert!(status.contains(" 200 "), "{status}");
        std::thread::spawn(move || {
            let mut id = String::new();
            for line in lines.map_while(Result::ok) {
                if let Some(said) = line.strip_prefix("id: ") {
                    id = said.to_string();
                } else if let Some(data) = line.strip_prefix("data: ") {
                    let _ = tx.send((id.clone(), serde_json::from_str(data).unwrap()));
                }
            }
        });
        Events { socket, got }
    }

    fn said(&self, text: &str) {
        let text = said(&format!("@{SLOT} {text}"));
        self.fake.say(&[Ev::J(text)]);
    }

    /// The notes about the session that were posted.
    fn notes(&self) -> Vec<String> {
        let posted = &self.fake.st().posted;
        let notes = posted
            .iter()
            .filter(|(_, _, c)| c["test.mark.auto"] == "away");
        notes.map(|(_, _, c)| c["body"].to_string()).collect()
    }

    fn end(&mut self) {
        // SAFETY: a signal to a child that has not been waited for.
        unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
        let ended = wait_timeout(&mut self.child, secs(8.0));
        assert_eq!(ended.and_then(|s| s.code()), Some(0), "{}", self.log());
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn requests() {
    let case = Case::new("requests", "");
    assert!(
        case.log()
            .contains(&format!("starting on 127.0.0.1:{}/mcp", case.port))
    );

    // A version that isn't known here is answered with one that is.
    let (session, version) = case.session_of("2026-07-28");
    assert_eq!(version, "2025-11-25");
    assert_eq!(case.session_of("2025-06-18").1, "2025-06-18");

    // The id is given back as it was written.
    let list = r#"{"jsonrpc": "2.0", "id": 12345678901234567890123, "method": "tools/list"}"#;
    let answer = case
        .request("POST")
        .header("Mcp-Session-Id", &session)
        .body(list);
    let answer = answer.send().unwrap().text().unwrap();
    assert!(answer.contains("12345678901234567890123"), "{answer}");
    assert!(answer.contains("room_history"), "{answer}");

    let told = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    assert_eq!(case.post(Some(&session), told.clone()).0, 202);
    assert_eq!(case.post(Some("another"), told.clone()).0, 404);
    assert_eq!(case.post(None, json!([told])).0, 400);
    let foreign = case
        .request("POST")
        .header("Host", "rebound.example")
        .body("{}");
    assert_eq!(foreign.send().unwrap().status(), 403);
    let named = case
        .request("POST")
        .header("Host", "Bridge.Example:80")
        .body("{}");
    assert_eq!(named.send().unwrap().status(), 202);
    let page = case
        .request("POST")
        .header("Origin", "http://localhost")
        .body("{}");
    assert_eq!(page.send().unwrap().status(), 403);
    let long = case.request("POST").body(" ".repeat(2 * 1024 * 1024));
    assert_eq!(long.send().unwrap().status(), 413);

    // A post takes one request, and no session.
    let sent = case.tool(
        "reply",
        json!({"chat_id": "#main", "text": "from a script"}),
    );
    assert!(sent.starts_with("sent to"), "{sent}");
    assert_eq!(
        case.fake.st().posted.last().unwrap().2["body"],
        "from a script"
    );

    // A session that has ended is none.
    let end = |id: &str| case.request("DELETE").header("Mcp-Session-Id", id).send();
    assert_eq!(end(&session).unwrap().status(), 204);
    assert_eq!(end(&session).unwrap().status(), 404);
    let stream = case.request("GET").header("Mcp-Session-Id", &session);
    assert_eq!(stream.send().unwrap().status(), 404);
}

#[test]
fn events_wait_until_a_session_has_them() {
    let mut case = Case::new("events", "");
    // Said while there is no session: also a bridge that starts again has it.
    let first = said(&format!("@{SLOT} the first"));
    case.fake.say(&[Ev::J(first.clone())]);
    sleep(1.0);
    let place = case.fake.st().asked.last().unwrap().1.clone();
    case.end();
    case.fake.clear_polling();
    case.child = started(&case.home, "bridge.log");
    case.is_up();
    assert_eq!(case.fake.st().asked.last().unwrap().1, place);
    // A homeserver gives it again from there: this one has to be told.
    case.fake.say(&[Ev::J(first)]);
    let one = case.session();
    let stream = case.events(&one, None);
    stream.expect("the first");

    // Another session takes nothing from the one that is there.
    let two = case.session();
    let other = case.events(&two, None);
    case.said("the second");
    let id = stream.expect("the second");
    other.nothing(0.5);

    // The stream breaks at once: whether it came isn't known, and it is given
    // again. Unless the session says that it had it.
    drop(stream);
    let stream = case.events(&one, None);
    assert_eq!(stream.expect("the second"), id);
    drop(stream);
    let stream = case.events(&one, Some(&id));
    stream.nothing(3.0);

    // One that was taken isn't given again.
    case.said("the third");
    stream.expect("the third");
    sleep(3.0);
    drop(stream);
    let stream = case.events(&one, None);
    stream.nothing(1.0);
    other.nothing(0.1);

    // When the first has ended the other has delivery.
    let end = case.request("DELETE").header("Mcp-Session-Id", &one);
    assert_eq!(end.send().unwrap().status(), 204);
    case.said("the fourth");
    other.expect("the fourth");
}

#[test]
fn a_session_that_is_away_is_said() {
    let case = Case::new("away", "away = 2\naway_to = \"#main\"");
    // A script's request is no session.
    case.tool("rooms", json!({}));
    until(10.0, || "it isn't said".into(), || case.notes().len() == 1);
    assert!(case.notes()[0].contains("is not connected"));
    sleep(3.0);
    assert_eq!(case.notes().len(), 1, "said again");
    let session = case.session();
    let _stream = case.events(&session, None);
    until(10.0, || "it isn't said".into(), || case.notes().len() == 2);
    assert!(case.notes()[1].contains("is connected again"));
}

#[test]
fn only_the_named_listener_is_pushed_to() {
    let case = Case::new("listener", "listener = \"the main\"");
    let url = format!("http://127.0.0.1:{}/mcp", case.port);
    let begin = |url: &str| {
        let begin = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"});
        let request = reqwest::blocking::Client::new().post(url);
        let answer = request.body(begin.to_string()).send().unwrap();
        let id = answer.headers()["mcp-session-id"]
            .to_str()
            .unwrap()
            .to_string();
        let said: Value = serde_json::from_str(&answer.text().unwrap()).unwrap();
        (id, said["result"]["capabilities"].clone())
    };
    // Whoever comes first: another has the tools, and no stream.
    for query in ["", "?listener=", "?listener=other", "?x=the%20main"] {
        let url = format!("{url}{query}");
        let (other, can) = begin(&url);
        assert_eq!(can, json!({"tools": {}}), "{url}");
        let stream = reqwest::blocking::Client::new().get(&url);
        let stream = stream.header("Mcp-Session-Id", other).send().unwrap();
        assert_eq!(stream.status(), 405, "{url}");
    }
    let (main, can) = begin(&format!("{url}?listener=the%20main"));
    assert!(can["experimental"]["test/channel"].is_object(), "{can}");
    let stream = case.events_at("/mcp?listener=the%20main", &main, None);
    case.said("to the main one");
    stream.expect("to the main one");
}

#[test]
fn files_are_posted_from_the_shared_directory_alone() {
    let case = Case::new("files", "max_media = 1000");
    let shared = case.home.path().join("shared");
    let login = case
        .home
        .path()
        .join(format!(".config/matrix-bridge/{SLOT}.json"));
    let post =
        |path: &std::path::Path| case.tool("post_image", json!({"chat_id": "#main", "path": path}));
    std::fs::write(shared.join("a.txt"), "a file").unwrap();
    let said = post(&shared.join("a.txt"));
    assert!(said.starts_with("posted a.txt"), "{said}");

    symlink(&login, shared.join("link.txt")).unwrap();
    symlink(login.parent().unwrap(), shared.join("dir")).unwrap();
    let through = shared.join(format!("dir/{SLOT}.json"));
    let up = shared.join(format!("../.config/matrix-bridge/{SLOT}.json"));
    for path in [&login, &shared.join("link.txt"), &through, &up, &shared] {
        let said = post(path);
        assert!(said.contains("is no file in"), "{}: {said}", path.display());
    }
    std::fs::write(shared.join("big.txt"), "x".repeat(1001)).unwrap();
    let said = post(&shared.join("big.txt"));
    assert!(said.contains("larger than"), "{said}");
    assert_eq!(case.fake.st().posted.len(), 1);
}
