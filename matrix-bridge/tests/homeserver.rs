//! The bridge against a real homeserver: continuwuity (`conduwuit`), started
//! by the test on a spare port with a database in a directory of its own,
//! so that it touches no other server. It has only what the model of
//! `fake_walk.rs` can't honestly stand in for: registration (the session's
//! account at the bridge's first start, and `adduser`) and `login`; the
//! places of the server's stream across a restart of the server; a timeline
//! the server itself says is `limited`; and what it answers a sync from a
//! place it never gave.
//!
//! The server is `$CONDUWUIT`, or `conduwuit` on the PATH. Without either the
//! test says so and passes; with `$CONDUWUIT` set, a server that can't be used
//! fails it.

mod common;

use std::fs::File;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Instant;

use serde_json::json;

use common::client::{self, Client, request};
use common::walk::{SLOT, Walk};
use common::{WAIT, mode, save_creds, secs, sleep, spare_port, step};

const TOKEN: &str = "test-token";

/// The server to run, if there is one.
fn conduwuit() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("CONDUWUIT").filter(|p| !p.is_empty()) {
        let path = PathBuf::from(path);
        assert!(
            path.is_file(),
            "$CONDUWUIT is {}, which is no file",
            path.display()
        );
        return Some(path);
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join("conduwuit"))
        .find(|p| p.is_file())
}

/// continuwuity, with the settings that matter to the bridge.
struct Server {
    binary: PathBuf,
    url: String,
    config: PathBuf,
    log: PathBuf,
    process: Option<Child>,
}

impl Server {
    fn new(binary: PathBuf, home: &Path, name: &str, tokens: &Path) -> Server {
        let port = spare_port();
        let config = home.join("continuwuity.toml");
        std::fs::create_dir_all(tokens.parent().unwrap()).unwrap();
        std::fs::write(tokens, format!("{TOKEN}\n")).unwrap();
        std::fs::write(
            &config,
            format!(
                r#"[global]
server_name = "{name}"
address = ["127.0.0.1"]
port = {port}
database_path = "{db}"
allow_federation = false
trusted_servers = []
allow_encryption = false
allow_registration = true
registration_token_file = "{tokens}"
new_user_displayname_suffix = ""
"#,
                db = home.join("db").display(),
                tokens = tokens.display(),
            ),
        )
        .unwrap();
        Server {
            binary,
            url: format!("http://127.0.0.1:{port}"),
            config,
            log: home.join("server.log"),
            process: None,
        }
    }

    fn start(&mut self) {
        let log = File::options()
            .create(true)
            .append(true)
            .open(&self.log)
            .unwrap();
        let mut command = Command::new(&self.binary);
        command
            .arg("-c")
            .arg(&self.config)
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log);
        // The server dies with the test, even one that is killed: it is not
        // left running on its own. (The signal comes when the thread that
        // started it ends, which is the test's own.)
        unsafe {
            command.pre_exec(|| {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let process = command
            .spawn()
            .unwrap_or_else(|e| panic!("can't start {}: {e}", self.binary.display()));
        self.process = Some(process);
        let deadline = Instant::now() + secs(60.0);
        loop {
            let up = reqwest::blocking::Client::builder()
                .timeout(secs(2.0))
                .build()
                .unwrap()
                .get(format!("{}/_matrix/client/versions", self.url))
                .send()
                .is_ok_and(|r| r.status().is_success());
            if up {
                return;
            }
            let child = self.process.as_mut().unwrap();
            assert!(
                child.try_wait().unwrap().is_none(),
                "the server stopped: see {}",
                self.log.display()
            );
            assert!(Instant::now() < deadline, "the server didn't start");
            sleep(0.3);
        }
    }

    /// A new server lets nobody register before its first account is made,
    /// with a token that it only writes to its log.
    fn first_token(&self) -> String {
        let deadline = Instant::now() + secs(20.0);
        loop {
            let log = strip_colours(&std::fs::read_to_string(&self.log).unwrap_or_default());
            if let Some((_, rest)) = log.split_once("using the registration token ") {
                return rest.split_whitespace().next().unwrap().to_string();
            }
            assert!(
                Instant::now() < deadline,
                "the server's log has no token for the first account"
            );
            sleep(0.3);
        }
    }

    /// Asks it to stop. One that doesn't within 30s is killed, and fails the test.
    fn stop(&mut self) {
        let Some(mut child) = self.process.take() else {
            return;
        };
        unsafe {
            libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
        }
        if common::wait_timeout(&mut child, secs(30.0)).is_none() {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "the server didn't stop when asked: see {}",
                self.log.display()
            );
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(mut child) = self.process.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn strip_colours(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// An account on the server, saved where the bridge's commands look for it.
fn account(walk: &Walk, url: &str, name: &str) -> Client {
    let password = format!("{name}-account-0");
    let answer = client::register(url, name, &password, TOKEN);
    save_creds(&walk.creds, name, &answer, &password);
    Client::new(url, &answer)
}

fn login(url: &str, name: &str, password: &str) -> Client {
    let answer = request(
        url,
        "POST",
        "/_matrix/client/v3/login",
        Some(&json!({"type": "m.login.password",
                     "identifier": {"type": "m.id.user", "user": name},
                     "password": password})),
        None,
        None,
    )
    .unwrap_or_else(|e| panic!("login {name}: {e:?}"));
    Client::new(url, &answer)
}

#[test]
fn real_homeserver() {
    let Some(binary) = conduwuit() else {
        eprintln!(
            "real_homeserver: skipped: no continuwuity (set $CONDUWUIT, or put conduwuit on the PATH)"
        );
        return;
    };
    let mut walk = Walk::new("real", "");
    let tokens = walk.home_path(
        walk.config["homeserver"]["registration_tokens"]
            .as_str()
            .unwrap(),
    );
    let mut server = Server::new(binary, walk.home(), &walk.server_name.clone(), &tokens);
    walk.url = server.url.clone();
    walk.bridge
        .env
        .insert("MATRIX_BRIDGE_URL".into(), server.url.clone());
    let url = server.url.clone();

    server.start();
    client::register(&url, "first", "first-account-0", &server.first_token());
    let user = account(&walk, &url, &walk.user.clone());
    // The rooms; that setup makes them once is a step of fake_walk.rs.
    walk.run(&["setup", &walk.user], &[], None, 0);
    let park = user.resolve(&walk.commons);

    // The session's account is made at the bridge's first start, with the
    // token of the file.
    let got = walk.start_ready(&user, &park);
    assert_eq!(got["meta"]["kind"], "mention", "{got}");
    step("the bridge registers its account at its first start, and delivers");

    check_backlog(&mut walk, &mut server, &user, &park);
    check_people(&walk, &url, &park);
    server.stop();
}

/// What is sent while the server is away, or more than the server gives, is
/// delivered; and a record of where it was that is of no use is passed over.
fn check_backlog(walk: &mut Walk, server: &mut Server, user: &Client, park: &str) {
    // What the bridge had saved of where it was, for the records of no use.
    walk.bridge.stop();
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(walk.state_file()).unwrap()).unwrap();
    walk.bridge.start();

    // The server is away for a few seconds. The bridge may have tried
    // meanwhile, more than once: what it says of that is taken as it comes.
    server.stop();
    sleep(3.0);
    server.start();
    user.send_text(
        park,
        &format!("@{SLOT} sent before you were connected again"),
    );
    walk.expect_after_outage("sent before you were connected again");
    walk.bridge.nothing(3.0);
    step("what is sent before it has connected again is delivered");

    walk.bridge.stop();
    for n in 0..120 {
        user.send_text(park, &format!("@{SLOT} one of many, number {n}"));
    }
    walk.bridge.start();
    let (mut numbers, mut notices) = (Vec::new(), Vec::new());
    while let Some(got) = walk.bridge.next(5.0) {
        let content = got["content"].as_str().unwrap();
        if got["meta"]["kind"] == "digest" {
            // It says, once and first, that it was not given all.
            assert!(
                numbers.is_empty()
                    && content.contains("skipped")
                    && got["meta"]["chat_id"] == walk.commons.as_str(),
                "{got}"
            );
            notices.push(got);
            continue;
        }
        numbers.push(content.rsplit(' ').next().unwrap().parse::<u32>().unwrap());
    }
    assert_eq!(numbers, (20..120).collect::<Vec<_>>());
    assert_eq!(notices.len(), 1, "{notices:?}");
    step(
        "after very many messages it delivers the newest 100, in order, and says that there were more",
    );

    // Where it was is of no use: the file is damaged, or from another server.
    let mut far = saved.clone();
    far["since"] = json!("999999999");
    let mut nonsense = saved.clone();
    nonsense["since"] = json!("nonsense");
    let mut other = saved.clone();
    other["user_id"] = json!(format!("@other:{}", walk.server_name));
    for (what, content) in [
        ("damaged", "{".to_string()),
        ("far ahead", far.to_string()),
        ("no token", nonsense.to_string()),
        ("another account's", other.to_string()),
    ] {
        walk.bridge.stop();
        user.send_text(park, &format!("@{SLOT} lost with a file that is {what}"));
        std::fs::write(walk.state_file(), content).unwrap();
        walk.bridge.start();
        let deadline = Instant::now() + secs(WAIT as f64);
        let got = loop {
            user.send_text(
                park,
                &format!("@{SLOT} still there with a file that is {what}?"),
            );
            if let Some(got) = walk.bridge.next(2.0) {
                break got;
            }
            assert!(
                Instant::now() < deadline,
                "nothing is delivered with a file that is {what}"
            );
        };
        assert!(
            got["content"].as_str().unwrap().contains("still there"),
            "{got}"
        );
        while walk.bridge.next(2.0).is_some() {}
    }
    step("with a record that is of no use, it starts from now");
}

/// The commands that make accounts.
fn check_people(walk: &Walk, url: &str, park: &str) {
    let other = walk.other_human.clone();
    let made = walk.run(&["adduser", &other, "--token", TOKEN], &[], None, 0);
    assert!(
        made.starts_with(&format!("user: @{other}:{}\npassword: ", walk.server_name)),
        "{made}"
    );
    let password = made.trim().rsplit(' ').next().unwrap().to_string();
    let saved = walk.run(&["login", &other, &password], &[], None, 0);
    let path = walk.creds.join(format!("{other}.json"));
    assert_eq!(saved, format!("saved {}\n", path.display()));
    assert_eq!(mode(&path), 0o600);
    let human = Client::saved(url, &walk.creds, &other);
    human.join(park);
    // With the token of the file.
    let made = walk.run(&["adduser", "robot"], &[], None, 0);
    let robot = login(url, "robot", made.trim().rsplit(' ').next().unwrap());
    robot.join(park);
    let made = walk.run(&["adduser", "pal"], &[], None, 0);
    let agent = login(url, "pal", made.trim().rsplit(' ').next().unwrap());
    agent.join(park);
    step("adduser and login make an account and save it");
}
