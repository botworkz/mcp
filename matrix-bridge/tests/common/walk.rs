//! The bridge walked through as a session uses it, against a homeserver that
//! keeps rooms: the model in the test, or continuwuity. The names come from
//! `config.example.toml`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

use super::bridge::{Bridge, Env, env_without};
use super::client::Client;
use super::{BRIDGE, Scratch, WAIT, secs, wait_timeout};

pub const SLOT: &str = "tester";

pub struct Walk {
    // The bridge goes before the directory it is in.
    pub bridge: Bridge,
    pub home: Scratch,
    pub url: String,
    pub config: toml::Table,
    pub server_name: String,
    pub user: String,
    pub other_human: String,
    pub humans: Vec<String>,
    pub commons: String,
    pub private: String,
    pub slot_id: String,
    pub creds: PathBuf,
}

/// The config the walk reads, as the bridge does.
pub fn config_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("config.example.toml")
}

pub fn read_config() -> toml::Table {
    std::fs::read_to_string(config_path())
        .unwrap()
        .parse()
        .unwrap()
}

pub struct Run {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Walk {
    pub fn new(name: &str, url: &str) -> Walk {
        let config = read_config();
        let text = |v: &toml::Value| v.as_str().unwrap().to_string();
        let server_name = text(&config["homeserver"]["server_name"]);
        let user = text(&config["people"]["user"]);
        let humans: Vec<String> = config["people"]["humans"]
            .as_array()
            .unwrap()
            .iter()
            .map(text)
            .collect();
        let other_human = humans.iter().find(|h| **h != user).unwrap().clone();
        let commons = text(&config["bridge"]["default_room"]);
        let private = format!(
            "#{}",
            config["rooms"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r.get("invite_only").and_then(toml::Value::as_bool) == Some(true))
                .map(|r| text(&r["alias"]))
                .unwrap()
        );
        let home = Scratch::new(name);
        let home_s = home.path().display().to_string();
        let drop = [
            "MATRIX_BRIDGE_ROLE",
            "MATRIX_BRIDGE_CONF",
            "MATRIX_BRIDGE_SERVER",
            "MATRIX_BRIDGE_HUMANS",
            "MATRIX_BRIDGE_ACCOUNT",
            "MATRIX_BRIDGE_BOTS",
            "MATRIX_BRIDGE_ANNOUNCE",
            "MATRIX_BRIDGE_ENGAGED",
            "MATRIX_BRIDGE_LATE",
        ];
        let mut env: Env = env_without(|k| drop.contains(&k));
        for (k, v) in [
            ("HOME", home_s.as_str()),
            ("XDG_RUNTIME_DIR", &home_s),
            ("MATRIX_BRIDGE_URL", url),
            ("MATRIX_BRIDGE_CONFIG", &config_path().display().to_string()),
            ("MATRIX_BRIDGE_NICK", SLOT),
            ("MATRIX_BRIDGE_ACK", "0"),
            ("MATRIX_BRIDGE_DIGEST", "0"),
        ] {
            env.insert(k.into(), v.into());
        }
        let bridge = Bridge::new(env, home.path().to_path_buf());
        Walk {
            bridge,
            creds: home.path().join(".config/matrix-bridge"),
            home,
            url: url.to_string(),
            config,
            slot_id: format!("@{SLOT}:{server_name}"),
            server_name,
            user,
            other_human,
            humans,
            commons,
            private,
        }
    }

    pub fn home(&self) -> &Path {
        self.home.path()
    }

    /// The path of the config with `~` for the walk's home.
    pub fn home_path(&self, configured: &str) -> PathBuf {
        match configured.strip_prefix("~/") {
            Some(rest) => self.home().join(rest),
            None => PathBuf::from(configured),
        }
    }

    pub fn state_file(&self) -> PathBuf {
        self.home()
            .join(format!(".local/state/matrix-bridge/{SLOT}.json"))
    }

    pub fn client(&self, creds: &Value) -> Client {
        Client::new(&self.url, creds)
    }

    /// One of the bridge's commands, with more in its environment.
    pub fn run_full(&self, args: &[&str], env: &[(&str, &str)], stdin: Option<&str>) -> Run {
        let mut child = Command::new(BRIDGE)
            .args(args)
            .env_clear()
            .envs(&self.bridge.env)
            .envs(env.iter().copied())
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(text) = stdin {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(text.as_bytes())
                .unwrap();
        }
        let mut out = child.stdout.take().unwrap();
        let mut err = child.stderr.take().unwrap();
        let reading = std::thread::spawn(move || {
            let (mut o, mut e) = (String::new(), String::new());
            let _ = std::io::Read::read_to_string(&mut out, &mut o);
            let _ = std::io::Read::read_to_string(&mut err, &mut e);
            (o, e)
        });
        let Some(status) = wait_timeout(&mut child, secs(90.0)) else {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{args:?} didn't end");
        };
        let (stdout, stderr) = reading.join().unwrap();
        Run {
            status: status.code().unwrap_or(-1),
            stdout,
            stderr,
        }
    }

    /// The output of one of the bridge's commands: stdout if it is to
    /// succeed, stderr if not.
    pub fn run(
        &self,
        args: &[&str],
        env: &[(&str, &str)],
        stdin: Option<&str>,
        status: i32,
    ) -> String {
        let done = self.run_full(args, env, stdin);
        assert_eq!(
            done.status, status,
            "{args:?}: {}\n{}",
            done.stdout, done.stderr
        );
        if status == 0 {
            done.stdout
        } else {
            done.stderr
        }
    }

    /// Starts the bridge, and waits until it delivers: until it is ready, it
    /// takes messages for old ones. What it has delivered by then is passed over.
    pub fn start_ready(&mut self, user: &Client, park: &str) -> Value {
        self.start_ready_with(user, park, &format!("@{SLOT} are you there?"))
    }

    pub fn start_ready_with(&mut self, user: &Client, park: &str, text: &str) -> Value {
        self.bridge.start();
        let deadline = std::time::Instant::now() + secs(WAIT as f64);
        let got = loop {
            user.send_text(park, text);
            if let Some(got) = self.bridge.next(2.0) {
                break got;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the bridge delivers nothing: see bridge.log"
            );
        };
        while self.bridge.next(2.0).is_some() {}
        got
    }

    /// The next message pushed is this mention, after the server was away. If
    /// it was away for long enough (three tries of the bridge, which a slow
    /// machine makes more likely), the bridge has told the session that
    /// nothing came, and tells it that it comes again: those two lines, once each.
    pub fn expect_after_outage(&self, text: &str) {
        let mut told = Vec::new();
        let got = loop {
            let got = self
                .bridge
                .next(60.0)
                .unwrap_or_else(|| panic!("{text:?} was not delivered: see bridge.log"));
            if got["meta"] != serde_json::json!({"kind": "digest"}) {
                break got;
            }
            let content = got["content"].as_str().unwrap();
            let said = content.split_once("] ").unwrap().1;
            told.push(
                said.split(',')
                    .next()
                    .unwrap()
                    .split(':')
                    .next()
                    .unwrap()
                    .to_string(),
            );
        };
        assert!(
            got["content"].as_str().unwrap().contains(text) && got["meta"]["kind"] == "mention",
            "{got}"
        );
        let away = [
            "the bridge is not following the rooms",
            "the bridge is following the rooms again",
        ];
        assert!(told.is_empty() || told == away, "{told:?}");
    }

    /// The number of rooms in the config.
    pub fn rooms(&self) -> usize {
        self.config["rooms"].as_array().unwrap().len()
    }
}
