//! `say` sends nothing that was meant as a flag.

use std::process::{Command, Stdio};

/// Runs `say` with no homeserver: what gets as far as sending can't succeed.
fn say(args: &[&str]) -> (Option<i32>, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_matrix-bridge"))
        .arg("say")
        .args(args)
        .env_clear()
        .env("MATRIX_BRIDGE_CONFIG", "/dev/null")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let text = [out.stdout, out.stderr].concat();
    (
        out.status.code(),
        String::from_utf8_lossy(&text).into_owned(),
    )
}

#[test]
fn flags_are_not_text() {
    for help in ["-h", "--help"] {
        let (code, text) = say(&[help]);
        assert_eq!(code, Some(0), "{text}");
        assert!(text.starts_with("usage:"), "{text}");
    }
    for args in [
        &["--hepl"][..],
        &["-x", "hello"],
        &["-"],
        &["-t", "#a", "--all"],
    ] {
        let (code, text) = say(args);
        assert_ne!(code, Some(0), "{text}");
        assert!(text.contains("unknown flag"), "{text}");
    }
    // After `--` a dash is text: it gets as far as needing an account.
    let (_, text) = say(&["--", "--help"]);
    assert!(
        !text.contains("unknown flag") && !text.starts_with("usage:"),
        "{text}"
    );
}
