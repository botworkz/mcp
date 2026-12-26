//! The bridge as a session has it: `matrix-bridge mcp` on a pipe, what it
//! pushes, and what it answers.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use serde_json::{Value, json};

use super::{BRIDGE, WAIT, secs, wait_timeout};

pub type Env = BTreeMap<String, String>;

/// An answer of the bridge: as it was read, and the line it was written as.
pub struct Answer {
    pub value: Value,
    pub line: String,
}

/// `matrix-bridge mcp` for the slot, and what it gives its session.
pub struct Bridge {
    pub env: Env,
    pub home: PathBuf,
    pub process: Option<Child>,
    stdin: Option<ChildStdin>,
    pushed: Receiver<Value>,
    pub answers: Receiver<Answer>,
    asked: u64,
    pub log: PathBuf,
}

impl Bridge {
    pub fn new(env: Env, home: PathBuf) -> Bridge {
        Bridge {
            log: home.join("bridge.log"),
            env,
            home,
            process: None,
            stdin: None,
            pushed: channel().1,
            answers: channel().1,
            asked: 0,
        }
    }

    pub fn start(&mut self) {
        self.start_with(false, "bridge.log");
    }

    /// With `gone`, its session doesn't read what it is given any more.
    pub fn start_with(&mut self, gone: bool, log: &str) {
        self.log = self.home.join(log);
        let stderr = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log)
            .unwrap();
        let stdout = if gone {
            let (reader, writer) = std::io::pipe().unwrap();
            drop(reader);
            Stdio::from(writer)
        } else {
            Stdio::piped()
        };
        let mut child = Command::new(BRIDGE)
            .arg("mcp")
            .env_clear()
            .envs(&self.env)
            .stdin(Stdio::piped())
            .stdout(stdout)
            .stderr(stderr)
            .spawn()
            .unwrap();
        self.stdin = child.stdin.take();
        let (pushed, pushed_rx) = channel();
        let (answers, answers_rx) = channel();
        self.pushed = pushed_rx;
        self.answers = answers_rx;
        if let Some(out) = child.stdout.take() {
            std::thread::spawn(move || {
                for line in BufReader::new(out).lines() {
                    let Ok(line) = line else { break };
                    let message: Value = serde_json::from_str(&line)
                        .unwrap_or_else(|e| panic!("the bridge wrote no JSON ({e}): {line}"));
                    // Pushes are its only notifications, on whichever channel the config names.
                    let method = message.get("method").and_then(Value::as_str);
                    if method.is_some_and(|m| m.starts_with("notifications/")) {
                        let _ = pushed.send(message["params"].clone());
                    } else if message.get("id").is_some() {
                        let _ = answers.send(Answer {
                            value: message,
                            line,
                        });
                    }
                }
            });
        }
        self.process = Some(child);
    }

    pub fn child(&mut self) -> &mut Child {
        self.process.as_mut().expect("the bridge was started")
    }

    /// The bridge's process id.
    pub fn pid(&mut self) -> i32 {
        self.child().id() as i32
    }

    /// Whether it still runs.
    pub fn running(&mut self) -> bool {
        self.child().try_wait().unwrap().is_none()
    }

    /// Writes to its stdin as it is.
    pub fn write_raw(&mut self, bytes: &[u8]) {
        let stdin = self.stdin.as_mut().expect("its stdin is open");
        stdin.write_all(bytes).unwrap();
        stdin.flush().unwrap();
    }

    /// Its end of the pipe closes, as when the session ends.
    pub fn close_stdin(&mut self) {
        self.stdin = None;
    }

    pub fn stop(&mut self) {
        self.close_stdin();
        let mut child = self.process.take().expect("the bridge was started");
        if wait_timeout(&mut child, Duration::from_secs(30)).is_none() {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the bridge didn't stop when its session ended");
        }
    }

    pub fn kill(&mut self) {
        self.stdin = None;
        if let Some(mut child) = self.process.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    pub fn log_text(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    pub fn next(&self, wait: f64) -> Option<Value> {
        self.pushed.recv_timeout(secs(wait)).ok()
    }

    /// The next message pushed is this one.
    pub fn expect(&self, text: &str, kind: &str) -> Value {
        self.expect_within(text, kind, WAIT as f64)
    }

    pub fn expect_within(&self, text: &str, kind: &str, wait: f64) -> Value {
        let got = self
            .next(wait)
            .unwrap_or_else(|| panic!("{text:?} was not delivered: see {}", self.log.display()));
        let content = got["content"].as_str().unwrap_or_default();
        assert!(
            content.contains(text) && got["meta"]["kind"] == kind,
            "expected {text:?} as {kind}, got {got}"
        );
        got
    }

    pub fn nothing(&self, wait: f64) {
        if let Some(got) = self.next(wait) {
            panic!("delivered, and should not have been: {got}");
        }
    }

    /// The next answer, whichever it is.
    pub fn answer(&self, wait: f64) -> Answer {
        self.answers
            .recv_timeout(secs(wait))
            .expect("the bridge doesn't answer")
    }

    /// What it answers a request of the session.
    pub fn ask(&mut self, method: &str, params: Option<Value>) -> Value {
        self.asked += 1;
        let mut message = json!({"jsonrpc": "2.0", "id": self.asked, "method": method});
        if let Some(params) = params {
            message["params"] = params;
        }
        self.write_raw(format!("{message}\n").as_bytes());
        let answer = self.answer((WAIT + 10) as f64).value;
        assert!(
            answer["id"] == self.asked && answer["jsonrpc"] == "2.0",
            "{answer}"
        );
        answer
    }

    pub fn ping(&mut self) {
        assert_eq!(self.ask("ping", None)["result"], json!({}));
    }

    /// The result of a tool call, and its text. `error` is whether it must be
    /// an error, or None for either.
    pub fn tool_result(&mut self, name: &str, error: Option<bool>, arguments: Value) -> String {
        let result = self.ask(
            "tools/call",
            Some(json!({"name": name, "arguments": arguments})),
        )["result"]
            .clone();
        if let Some(error) = error {
            assert_eq!(
                result
                    .get("isError")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                error,
                "{result}"
            );
        }
        let content = result["content"].as_array().expect("content");
        assert_eq!(content.len(), 1, "{result}");
        assert_eq!(content[0]["type"], "text", "{result}");
        content[0]["text"].as_str().unwrap().to_string()
    }

    /// The text a tool gives, which is no error.
    pub fn tool(&mut self, name: &str, arguments: Value) -> String {
        self.tool_result(name, Some(false), arguments)
    }

    /// The text a tool gives, which is an error.
    pub fn tool_err(&mut self, name: &str, arguments: Value) -> String {
        self.tool_result(name, Some(true), arguments)
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.kill();
    }
}

/// The environment of the test, without the given variables.
pub fn env_without(drop: impl Fn(&str) -> bool) -> Env {
    std::env::vars().filter(|(k, _)| !drop(k)).collect()
}

/// A file's contents, or nothing.
pub fn read(path: &std::path::Path) -> String {
    let mut text = String::new();
    if let Ok(mut f) = File::open(path) {
        let _ = std::io::Read::read_to_string(&mut f, &mut text);
    }
    text
}
