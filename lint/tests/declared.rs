//! What is refused in the two files, and with which word.

use botwork_mcp_lint::{Config, Rules};

#[test]
fn rules_that_say_too_little_or_leave_a_guess_are_refused() {
    let base = "linters:\n- name: x\n";
    for (wrong, why) in [
        ("  run: [x]", "unknown field"),
        ("  args: [-x]", "takes no arguments from a repository"),
        ("  args:", "takes no arguments from a repository"),
        ("  version: 1.0", "quoted"),
        ("  version: yes", "quoted"),
        ("  include: x", "expected sequence"),
        ("  include: [\"\"]", "of files' paths"),
        ("  include: [/x]", "of files' paths"),
        ("  include: [\"!x\"]", "of files' paths"),
        ("  exclude: [x/]", "of files' paths"),
        ("  exclude: [../x]", "no path has"),
        ("  exclude: [./x]", "no path has"),
        ("  exclude: [\"[x\"]", "[x"),
        ("  name: z", "duplicate"),
        ("- name: x", "declared twice"),
    ] {
        let e = format!(
            "{:#}",
            Rules::read(&format!("{base}{wrong}\n")).unwrap_err()
        );
        assert!(e.contains(why), "{wrong}: {e}");
    }
    let none = format!("{:#}", Rules::read("linters: []\n").unwrap_err());
    assert!(none.contains("no linter"), "{none}");
}

#[test]
fn a_config_that_cant_be_meant_is_refused() {
    let sum = "0".repeat(64);
    let bare = |rest: &str| format!("tools: [{{name: t, version: \"1\", {rest}}}]");
    let tool = |rest: &str| bare(&format!("files: [\"*.t\"], {rest}"));
    let url = format!("url: \"https://x.example/t\", sha256: \"{sum}\"");
    let with = |rest: &str| format!("{}\n{rest}", tool("program: /bin/t"));
    let profile = |linter: &str| with(&format!("profiles: [{{name: p, linters: [{{{linter}}}]}}]"));
    let repo = |rest: &str| format!("repos: [{{name: r, {rest}}}]");
    for good in [
        "{}",
        &tool(&url),
        &profile("name: t, version: \"1\""),
        &profile("name: t"),
    ] {
        Config::read(good).unwrap();
    }
    for (wrong, why) in [
        (tool("program: t"), "path from /"),
        (bare("program: /t"), "files"),
        (bare("program: /t, files: []"), "no glob"),
        (tool("program: /t, batch: 0"), "batch"),
        (tool("program: /t, variants: {x: {}}"), "args"),
        (
            tool("program: /t, variants: {\"x,y\": {args: []}}"),
            "variant's name",
        ),
        (tool("program: /t, args: [1.0]"), "quoted"),
        (tool("program: /t, answers: pattern"), "pattern"),
        (tool("program: /t, answers: pattern, pattern: x"), "message"),
        (tool("program: /t, pattern: \"(?<message>x)\""), "pattern"),
        (
            tool("program: /t, scope: tree"),
            "expected one of file, set",
        ),
        (tool("program: /t, config: [d/.t]"), "no path"),
        (tool("url: \"https://x.example/t\""), "sha256"),
        (tool(&format!("{url}, program: /bin/t")), "not both"),
        (tool(&format!("{url}, path: ../t")), "in the tar"),
        (tool("url: \"file:///t\", sha256: \"x\""), "no address"),
        (format!("{}\nx: 1", tool(&url)), "unknown field"),
        (profile("name: t, version: \"2\""), "no t 2"),
        (profile("name: s"), "no s"),
        (repo("url: u"), "accept"),
        (repo("url: \"\", accept: repo"), "no URL"),
        (repo("url: \"--x\", accept: repo"), "no URL"),
        (repo("url: u, accept: none"), "needs a profile"),
        (repo("url: u, accept: repo, profile: q"), "no profile q"),
        ("repos: [{name: ../r, url: u, accept: repo}]".into(), "name"),
    ] {
        let e = format!("{:#}", Config::read(&wrong).unwrap_err());
        assert!(e.contains(why), "{wrong}: {e}");
    }
}
