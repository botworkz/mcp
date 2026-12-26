//! `login` leaves an account's file alone when it is a link: something else keeps it.

use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Command, Stdio};

#[test]
fn login_refuses_an_account_that_is_a_link() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("login-link");
    let _ = std::fs::remove_dir_all(&dir);
    let (kept, creds) = (dir.join("vault.json"), dir.join("creds"));
    std::fs::create_dir_all(&creds).unwrap();
    std::fs::write(&kept, "the vault's").unwrap();
    // Nothing listens there: getting as far as asking it would be another error.
    let config = dir.join("config.toml");
    std::fs::write(
        &config,
        format!(
            "[homeserver]\nurl = \"http://127.0.0.1:1\"\nserver_name = \"test\"\n[paths]\ncredentials = \"{}\"\n",
            creds.display()
        ),
    )
    .unwrap();
    // One which leads somewhere, and one whose target is gone.
    for target in [kept.clone(), dir.join("gone.json")] {
        let link = creds.join("pup.json");
        let _ = std::fs::remove_file(&link);
        symlink(&target, &link).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_matrix-bridge"))
            .args(["login", "pup", "stub-password"])
            .env_clear()
            .env("HOME", &dir)
            .env("MATRIX_BRIDGE_CONFIG", &config)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stderr).into_owned();
        assert_ne!(out.status.code(), Some(0), "{text}");
        assert!(text.contains("is a link"), "{text}");
        assert_eq!(std::fs::read_link(&link).unwrap(), target);
        // Nothing beside it either, such as a temp file with the token.
        assert_eq!(std::fs::read_dir(&creds).unwrap().count(), 1);
    }
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), "the vault's");
}
