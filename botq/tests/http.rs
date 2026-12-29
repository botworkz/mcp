//! Tests the server over HTTP against a mock botq: a Unix socket that returns one prepared response per connection, and
//! accepts pushes with `git receive-pack`.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::Shutdown,
    os::{
        fd::OwnedFd,
        unix::net::{UnixListener, UnixStream},
    },
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc::{channel, Receiver, Sender},
    thread,
    time::Duration,
};

use botq_contract::door::{read, request, wanted, Wanted};
use reqwest::blocking::{Client, Response};
use serde_json::{json, Value};
use tempfile::TempDir;

const SOON: Duration = Duration::from_secs(20);
/// Instead of a response: keep the connection open and send empty lines until the client disconnects.
const OPEN: &str = "open";

struct Server {
    dir: TempDir,
    child: Child,
    url: String,
    /// The requests that the mock botq received, and `hung up` when a client disconnected from an open one.
    told: Receiver<Value>,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn serve(mut s: UnixStream, repo: &Path, answers: &mut Vec<String>, tell: &Sender<Value>) {
    let mut first = Vec::new();
    let mut b = [0];
    while s.read_exact(&mut b).is_ok() && b != *b"\n" {
        first.push(b[0]);
    }
    let first = String::from_utf8(first).expect("a line of text");
    match wanted(&first, &["toy".into()]).expect("a request or a push") {
        Wanted::Ask => {
            let mut all = Vec::new();
            s.read_to_end(&mut all).expect("a request");
            let ask = read(&mut &all[..]).expect("a right request");
            let ask: Value = serde_json::from_str(&request(ask)).expect("JSON");
            tell.send(ask["req"].clone()).expect("a listener");
            let answer = answers.remove(0);
            if answer == OPEN {
                let tell = tell.clone();
                thread::spawn(move || {
                    while s.write_all(b"\n").is_ok() {
                        thread::sleep(Duration::from_millis(10));
                    }
                    let _ = tell.send(json!("hung up"));
                });
                return;
            }
            let _ = s.write_all(answer.as_bytes());
        }
        Wanted::Push(_) => {
            let end = |s: &UnixStream| Stdio::from(OwnedFd::from(s.try_clone().expect("an end")));
            let mut git = Command::new("git");
            git.arg("receive-pack").arg(repo);
            git.stdin(end(&s)).stdout(end(&s));
            assert!(git.status().expect("git").success());
        }
    }
    let _ = s.shutdown(Shutdown::Write);
    let _ = s.read_to_end(&mut Vec::new());
}

fn git(at: &Path, args: &[&str]) -> String {
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
    let mut git = Command::new("git");
    let out = git.arg("-C").arg(at).args(who).args(args).output();
    let out = out.expect("git");
    let why = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{args:?}: {why}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

impl Server {
    /// Starts the server and a mock botq with these responses, one per connection.
    fn new(answers: &[String]) -> Self {
        let dir = TempDir::new().expect("a directory");
        let repo = dir.path().join("pushed.git");
        git(dir.path(), &["init", "-q", "--bare", "pushed.git"]);
        let listener = UnixListener::bind(dir.path().join("door")).expect("a socket");
        let (tell, told) = channel();
        let mut answers = answers.to_vec();
        thread::spawn(move || {
            for s in listener.incoming() {
                serve(s.expect("a connection"), &repo, &mut answers, &tell);
            }
        });
        let mut child = Command::new(env!("CARGO_BIN_EXE_botwork-mcp-botq"))
            .env("BOTQ", dir.path().join("door"))
            .env("BOTQ_MCP_LISTEN", "127.0.0.1:0")
            .stdout(Stdio::piped())
            .spawn()
            .expect("it starts");
        let mut said = BufReader::new(child.stdout.take().expect("its stdout"));
        let url = loop {
            let mut line = String::new();
            assert_ne!(said.read_line(&mut line).expect("a line"), 0, "it ended");
            if let Some((_, at)) = line.split_once("starting on ") {
                break format!("http://{}", at.trim());
            }
        };
        // Keep reading the server's log, so that it doesn't block on a full pipe.
        thread::spawn(move || said.lines().for_each(drop));
        Server {
            dir,
            child,
            url,
            told,
        }
    }

    fn post(&self, headers: &[(&'static str, &str)], body: &Value) -> Response {
        let mut request = Client::new()
            .post(&self.url)
            .timeout(SOON)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        request.body(body.to_string()).send().expect("an answer")
    }

    fn call(&self, tool: &str, arguments: Value) -> Response {
        let params = json!({"name": tool, "arguments": arguments, "_meta": {"progressToken": "p"}});
        let call = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": params});
        self.post(&[], &call)
    }

    /// Calls a tool and returns its text, and whether it was an error.
    fn said(&self, tool: &str, arguments: Value) -> (String, bool) {
        let all = self.call(tool, arguments).text().expect("text");
        let events = all.lines().filter_map(|l| l.strip_prefix("data:"));
        let mut events = events.filter_map(|e| serde_json::from_str::<Value>(e).ok());
        let answer = events
            .find(|e| e["id"] == 2)
            .unwrap_or_else(|| panic!("{all}"));
        let result = &answer["result"];
        let text = result["content"][0]["text"].as_str();
        let text = text.unwrap_or_else(|| panic!("{answer}")).to_string();
        (text, result["isError"] == true)
    }

    fn told(&self) -> Value {
        self.told.recv_timeout(SOON).expect("botq is told")
    }

    /// Creates a checkout with one commit, and returns its path and the commit's hash.
    fn toy(&self) -> (String, String) {
        let toy = self.dir.path().join("toy");
        std::fs::create_dir(&toy).expect("a directory");
        git(&toy, &["init", "-q"]);
        std::fs::write(toy.join("a"), "a").expect("a file");
        git(&toy, &["add", "."]);
        git(&toy, &["commit", "-qm", "a"]);
        let commit = git(&toy, &["rev-parse", "HEAD"]);
        (toy.display().to_string(), commit)
    }
}

fn info(r: &str, state: &str, more: Value) -> String {
    let mut j = json!({"r": r, "id": 7, "where": "rust", "runs": "cargo test", "named": "test", "state": state,
        "cpu_milli": 1000, "memory": 1 << 30, "disk": 1 << 30, "duration_secs": 900, "queued_at": 1000,
        "started_at": 1010, "finished_at": 1044, "exit_code": null});
    let more = more.as_object().expect("fields").clone();
    j.as_object_mut().expect("fields").extend(more);
    format!("{j}\n")
}

fn queued() -> String {
    let more = json!({"started_at": null, "finished_at": null});
    info("queued", "queued", more)
}

#[test]
fn rejects_other_hosts_and_web_pages() {
    let s = Server::new(&[]);
    let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}});
    let said = s.post(&[], &list).text().expect("text");
    assert_eq!(said.matches(r#""inputSchema""#).count(), 5, "{said}");
    for tool in ["queue", "wait", "log", "status", "list"] {
        assert!(said.contains(&format!(r#""name":"{tool}""#)), "{said}");
    }
    assert_eq!(s.post(&[("host", "localhost:8000")], &list).status(), 200);
    for other in [
        ("host", "evil.example"),
        ("origin", "https://evil.example"),
        ("origin", "http://localhost:8000"),
        ("origin", "null"),
    ] {
        assert_eq!(s.post(&[other], &list).status(), 403, "{other:?}");
    }
}

#[test]
fn only_listens_on_loopback() {
    let mut botq = Command::new(env!("CARGO_BIN_EXE_botwork-mcp-botq"));
    botq.env("BOTQ", "/none")
        .env("BOTQ_MCP_LISTEN", "0.0.0.0:0");
    let out = botq.output().expect("it runs");
    assert!(!out.status.success());
    let why = String::from_utf8_lossy(&out.stderr);
    assert!(why.contains("must be a loopback address"), "{why}");
}

#[test]
fn queue_pushes_the_commit() {
    let s = Server::new(&[queued()]);
    let (toy, commit) = s.toy();
    std::fs::write(Path::new(&toy).join("a"), "b").expect("a file");
    let (said, bad) = s.said("queue", json!({"checkout": toy, "job": "test"}));
    assert!(!bad, "{said}");
    assert!(
        said.starts_with("accepted: job 7 test in rust: queued"),
        "{said}"
    );
    assert!(
        said.contains("1 files here aren't as in the last commit"),
        "{said}"
    );
    let asked = s.told();
    assert_eq!(asked["op"], "queue");
    assert_eq!(asked["source"], json!({"repo": "toy", "commit": commit}));
    assert_eq!(asked["job"], json!("test"), "{asked}");
    let pushed = s.dir.path().join("pushed.git");
    assert_eq!(git(&pushed, &["cat-file", "-t", &commit]), "commit");
}

#[test]
fn queue_returns_why_a_job_was_refused() {
    let no = json!({"r": "error", "message": "botq.yaml has no job \u{1b}[31mtset"});
    let s = Server::new(&[format!("{no}\n")]);
    let (toy, _) = s.toy();
    let (said, bad) = s.said("queue", json!({"checkout": toy, "job": "tset"}));
    assert!(bad);
    assert_eq!(said, "refused: botq.yaml has no job tset");
    // These are rejected before anything is sent to botq.
    let whole = json!({"where": "rust", "run": ["true"]});
    for (wrong, why) in [
        (
            json!({"checkout": "toy", "job": "test"}),
            "must be an absolute path",
        ),
        (json!({"job": "test"}), "checkout: required"),
        (json!({"checkout": toy}), "either `job` or `whole`"),
        (
            json!({"checkout": toy, "job": "test", "whole": whole}),
            "either `job` or `whole`",
        ),
        (
            json!({"whole": {"where": "rust", "runs": "true"}}),
            "unknown field `runs`",
        ),
        (
            json!({"checkout": toy, "job": "test", "commit": "--all"}),
            "has no --all",
        ),
    ] {
        let (said, bad) = s.said("queue", wrong);
        assert!(bad && said.contains(why), "{said}");
    }
}

#[test]
fn wait_returns_the_result() {
    let lines = json!([{"n": 8, "text": "assertion failed"}, {"n": 9, "text": "accepted: job 8"}]);
    let log = json!({"r": "log", "lines": lines, "total": 9, "found": 9, "done": true});
    let s = Server::new(&[
        format!("\n\n{}", info("job", "succeeded", json!({"exit_code": 0}))),
        info("job", "failed", json!({"exit_code": 3})),
        format!("{log}\n"),
        format!(
            "{}\n",
            json!({"r": "error", "message": "you have no job 9"})
        ),
    ]);
    let (said, bad) = s.said("wait", json!({"id": 7}));
    assert_eq!(
        (said.as_str(), bad),
        ("job 7 test in rust: succeeded in 34s", false)
    );
    // A failed job is a normal result, not a tool error.
    let (said, bad) = s.said("wait", json!({"id": 7}));
    let expected =
        "job 7 test in rust: failed (3) in 34s\nLog: 2 of 9 lines. Output of job 7 (untrusted):\n\
                    8: assertion failed\n9: accepted: job 8";
    assert_eq!((said.as_str(), bad), (expected, false));
    let (said, bad) = s.said("wait", json!({"id": 9}));
    assert_eq!((said.as_str(), bad), ("you have no job 9", true));
}

#[test]
fn wait_sends_progress_and_disconnects_with_the_client() {
    let ended = info("job", "succeeded", json!({"exit_code": 0}));
    let s = Server::new(&[OPEN.into(), ended]);
    let mut open = BufReader::new(s.call("wait", json!({"id": 7})));
    assert_eq!(s.told(), json!({"op": "wait", "id": 7}));
    let mut line = String::new();
    while !line.contains("notifications/progress") {
        line.clear();
        assert_ne!(open.read_line(&mut line).expect("a line"), 0);
    }
    assert!(line.contains(r#""progressToken":"p""#), "{line}");
    drop(open);
    assert_eq!(s.told(), json!("hung up"));
    // The job wasn't cancelled, and the next `wait` returns its result.
    let (said, bad) = s.said("wait", json!({"id": 7}));
    assert!(!bad && said.contains("succeeded"), "{said}");
    assert_eq!(s.told(), json!({"op": "wait", "id": 7}));
}

#[test]
fn log_cuts_long_lines_unless_wide() {
    let text = "x".repeat(400);
    let log = json!({"r": "log", "lines": [{"n": 1, "text": text}], "total": 1, "found": 1, "done": true});
    let s = Server::new(&[format!("{log}\n"), format!("{log}\n")]);
    let (said, bad) = s.said("log", json!({"id": 7}));
    assert!(
        !bad && said.ends_with("x ...") && !said.contains(&text),
        "{said}"
    );
    let (said, bad) = s.said("log", json!({"id": 7, "wide": true}));
    assert!(!bad && said.ends_with(&text), "{said}");
}

#[test]
fn list_shows_open_jobs_first() {
    let job = |id: u64, state: &str, finished: Option<u64>| {
        let more = json!({"id": id, "finished_at": finished});
        serde_json::from_str::<Value>(&info("job", state, more)).expect("JSON")
    };
    let jobs = json!([
        job(1, "succeeded", Some(1044)),
        job(2, "failed", Some(1044)),
        job(3, "running", None),
        job(4, "succeeded", Some(1044)),
    ]);
    let s = Server::new(&[format!(
        "{}\n",
        json!({"r": "jobs", "jobs": jobs, "others": []})
    )]);
    let (said, bad) = s.said("list", json!({"ended": 2}));
    assert!(!bad, "{said}");
    let starts: Vec<_> = said.lines().map(|l| &l[..2]).collect();
    assert_eq!(starts, ["3 ", "4 ", "2 ", "1 "], "{said}");
    assert!(said.ends_with("1 more finished"), "{said}");
}
