//! What the integration tests share: the bridge as a session drives it, a
//! small Matrix client, the fake homeservers, and their files.
#![allow(dead_code)]

pub mod bridge;
pub mod client;
pub mod fake;
pub mod http;
pub mod model;
pub mod walk;

use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// The bridge, as cargo built it for the tests.
pub const BRIDGE: &str = env!("CARGO_BIN_EXE_matrix-bridge");

/// How long a step waits for what it expects, in seconds.
pub const WAIT: u64 = 30;

pub fn secs(s: f64) -> Duration {
    Duration::from_secs_f64(s)
}

pub fn sleep(s: f64) {
    std::thread::sleep(secs(s));
}

pub fn step(text: &str) {
    eprintln!("ok  {text}");
}

/// A port nothing listens on just now.
pub fn spare_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// The child's status, if it ends within `wait`.
pub fn wait_timeout(child: &mut Child, wait: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + wait;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return Some(status);
        }
        if Instant::now() > deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Waits until `done`, or fails with `what` after `wait` seconds.
pub fn until(wait: f64, what: impl Fn() -> String, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + secs(wait);
    while !done() {
        assert!(Instant::now() < deadline, "{}", what());
        sleep(0.2);
    }
}

/// A directory of a test's own under $TMPDIR, short enough for the bridge's
/// socket in it. It is removed when the test passes, and kept when it fails.
pub struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new(name: &str) -> Scratch {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "mb-{}-{}-{name}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        // The bridge's socket is in it, and a socket's path is short (108 bytes).
        let sock = dir.join("matrix-bridge-tester.sock");
        assert!(
            sock.as_os_str().len() < 108,
            "TMPDIR is too long for a socket's path: {}",
            sock.display()
        );
        Scratch(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("failed: the logs are in {}", self.0.display());
        } else {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

/// Saves an account as the bridge keeps it.
pub fn save_creds(dir: &Path, name: &str, answer: &serde_json::Value, password: &str) {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .unwrap();
    let creds = serde_json::json!({
        "user_id": answer["user_id"], "access_token": answer["access_token"],
        "device_id": answer.get("device_id"), "password": password,
    });
    std::fs::write(dir.join(format!("{name}.json")), creds.to_string()).unwrap();
}

/// The mode bits of a file.
pub fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .permissions()
        .mode()
        & 0o777
}
