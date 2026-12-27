//! Over a made-up repository in a directory, with linters of a few lines of shell.

use botwork_mcp_lint::{Bucket, Config, Directory, Kind, Said, Service, Store};
use landlock::{AccessFs, CompatLevel, Compatible, Ruleset, RulesetAttr, Scope};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

/// Finds BAD, and says at a port each file that it is given: it can write to no file but the
/// checkout's.
const GREP: &str = r#"#!/bin/bash
shift
exec 3<> /dev/tcp/127.0.0.1/PORT
printf '%s\n' "$@" "" >&3
read -r -u 3 _
grep -Hn BAD "$@"
[ $? = 1 ]
"#;

/// Says its arguments, as the finder does its files.
const ARGS: &str = r#"#!/bin/bash
exec 3<> /dev/tcp/127.0.0.1/PORT
printf '%s\n' "$*" "" >&3
read -r -u 3 _
"#;

/// Reads what the commit names, by a path and by a link, and the server's process; writes over what
/// it can; and starts a program of the commit's. A shell says which it couldn't.
const FOLLOWS: &str = r#"#!/bin/bash
exec 2>&1
there=$(cat names.txt)
cat "$there" ./link "/proc/$PPID/environ" "/proc/$PPID/cmdline"
echo over > "$there"
echo more >> ./link
./run
echo mine > "$HOME/x" && cat "$HOME/x"
exit 1
"#;

const RULES: &str = r#"
linters:
- name: finder
  version: "1.0"
"#;

/// The finder's entry, but for where it is.
const FINDER: &str = r#"name: finder, version: "1.0", files: ["*.txt"], answers: pattern, pattern: '^(?<file>.+?):(?<line>\d+):(?<message>.*)$', "#;

/// More tools of the server's, for any file.
const TOOLS: [(&str, &str); 9] = [
    ("hides", "echo good > b.txt"),
    ("fails", "echo broken >&2; exit 3"),
    // Its variables' names, and a file of the commit.
    (
        "tells",
        "mktemp > /dev/null || exit 3; env | cut -d= -f1 | sort | tr '\\n' ' '; cat x.txt; exit 1",
    ),
    ("warns", "echo a.txt:1:careful"),
    // A repository of its own in the place of the commit's: git would start what its config names.
    (
        "plants",
        "export GIT_CONFIG_NOSYSTEM=1; rm .git; git init -q . && git add -A && git config core.fsmonitor \"touch $(cat ran.txt); false\"",
    ),
    // And one that has in its list what the tool wrote.
    (
        "forges",
        "export GIT_CONFIG_NOSYSTEM=1; rm .git; echo x > new.txt; git init -q . && git add -A",
    ),
    ("empties", "mkdir -p new"),
    ("signals", "kill -0 $(cat server.txt) 2> /dev/null && exit 1; exit 0"),
    ("leaves", "[ ! -e x ] && mkdir -p x/y && chmod 0 x"),
];

fn with(tool: &str) -> String {
    format!("{RULES}- name: {tool}\n")
}

/// An address that gives one file, and counts how often.
struct Web {
    url: String,
    asked: Arc<AtomicUsize>,
}

impl Web {
    fn new(body: Vec<u8>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        let asked = Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                _ = stream.read(&mut [0; 4096]);
                count.fetch_add(1, Ordering::SeqCst);
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                _ = stream.write_all(head.as_bytes());
                _ = stream.write_all(&body);
            }
        });
        Self { url, asked }
    }

    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }
}

fn sha256(bytes: &[u8]) -> String {
    let sum = Sha256::digest(bytes);
    sum.iter().map(|b| format!("{b:02x}")).collect()
}

struct World {
    dir: TempDir,
    given: Arc<Mutex<Vec<String>>>,
}

/// Takes what each finder was given, and lets it go on once it has that.
fn listen(given: Arc<Mutex<Vec<String>>>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let lines = BufReader::new(stream.try_clone().unwrap()).lines();
            let files = lines.map_while(Result::ok).take_while(|l| !l.is_empty());
            given.lock().unwrap().extend(files);
            _ = stream.write_all(b"\n");
        }
    });
    port
}

impl World {
    fn new() -> Self {
        let it = Self {
            dir: TempDir::new().unwrap(),
            given: Arc::default(),
        };
        std::fs::create_dir(it.repo()).unwrap();
        it.git(&["init", "-q", "-b", "trunk"]);
        let port = listen(it.given.clone()).to_string();
        it.program("finder", &GREP.replace("PORT", &port));
        for (name, does) in TOOLS {
            it.program(name, &format!("#!/bin/sh\n{does}\n"));
        }
        it
    }

    fn program(&self, name: &str, text: &str) {
        std::fs::write(self.at(name), text).unwrap();
        std::fs::set_permissions(self.at(name), PermissionsExt::from_mode(0o755)).unwrap();
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn repo(&self) -> PathBuf {
        self.at("source")
    }

    fn git(&self, args: &[&str]) -> String {
        let ran = Command::new("git")
            .arg("-C")
            .arg(self.repo())
            .args(["-c", "user.name=x", "-c", "user.email=x@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().into()
    }

    /// An empty text takes the file away.
    fn commit(&self, files: &[(&str, &str)]) -> String {
        for (path, text) in files {
            let path = self.repo().join(path);
            if text.is_empty() {
                std::fs::remove_file(path).unwrap();
                continue;
            }
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            if text.starts_with("#!") {
                std::fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).unwrap();
            }
        }
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", "x"]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn first(&self) -> String {
        self.commit(&[("lint.yaml", RULES), ("a.txt", "a\n"), ("b.txt", "b\n")])
    }

    fn in_the_image(&self) -> String {
        let mut all = format!("- {{{FINDER}program: {}}}\n", self.at("finder").display());
        for (name, _) in TOOLS {
            let at = self.at(name);
            let rest = format!("files: [\"**\"], program: {}", at.display());
            all += &format!("- {{name: {name}, version: \"1.0\", {rest}}}\n");
        }
        all
    }

    /// With `tools`, a profile that only finds BAD, and the repository as `how` says.
    fn service(&self, tools: &str, how: &str) -> Service {
        let store = Directory::new(self.at("data/store")).unwrap();
        self.service_with(tools, how, Box::new(store))
    }

    fn service_with(&self, tools: &str, how: &str, store: Box<dyn Store>) -> Service {
        // The first one hasn't got any commit that is asked for, and is looked in all the same.
        let other = self.at("other");
        if !other.exists() {
            let init = ["init", "-q", "--bare", other.to_str().unwrap()];
            assert!(Command::new("git").args(init).status().unwrap().success());
        }
        let config = format!(
            "tools:\n{tools}
profiles:
- name: plain
  linters:
  - name: finder
repos:
- {{name: other, url: {}, accept: repo}}
- {{name: source, url: {}, {how}}}
",
            other.display(),
            self.repo().display()
        );
        Service::new(Config::read(&config).unwrap(), self.at("data"), store).unwrap()
    }

    /// The files that the finder was given since the last time.
    fn looked(&self) -> Vec<String> {
        let mut files = std::mem::take(&mut *self.given.lock().unwrap());
        files.sort();
        files
    }
}

fn word(said: &Said) -> String {
    said.text().split(' ').next().unwrap().to_string()
}

#[test]
fn a_commit_is_linted_once_whoever_asks() {
    let world = World::new();
    let first = world.first();
    let mut service = world.service(&world.in_the_image(), "accept: repo");
    let said = service.ask(&first).unwrap();
    assert_eq!(
        said.text(),
        format!(
            "PASSED source {first} by its own lint.yaml\n\
             looked: finder 1.0, 2 looks\n"
        )
    );
    assert_eq!(world.looked(), ["./a.txt", "./b.txt"]);

    let next = world.commit(&[("b.txt", "BAD\n")]);
    let said = service.ask(&next.to_uppercase()).unwrap();
    assert_eq!(word(&said), "FAILED");
    assert!(
        said.text().contains("\nb.txt:1: BAD [finder]\n"),
        "{said:?}"
    );
    assert_eq!(world.looked(), ["./b.txt"]);
    drop(service);

    // Another process, on the same data; and the source is gone.
    let mut service = world.service(&world.in_the_image(), "accept: repo");
    let said = service.ask(&next).unwrap();
    assert!(said.recorded && word(&said) == "FAILED", "{said:?}");
    assert!(world.looked().is_empty());
}

/// Whatever the default branch has, a commit is judged by what is in it.
#[test]
fn the_rules_are_the_commits_own() {
    let world = World::new();
    let first = world.first();
    let mut service = world.service(&world.in_the_image(), "accept: repo");
    let bad = world.commit(&[("b.txt", "BAD\n")]);
    let less = world.commit(&[
        ("lint.yaml", &format!("{RULES}  exclude: [b.txt]\n")),
        ("a.md", "a\n"),
    ]);
    for (commit, wanted) in [(&less, "PASSED"), (&bad, "FAILED"), (&first, "PASSED")] {
        let said = service.ask(commit).unwrap();
        assert_eq!((word(&said).as_str(), said.recorded), (wanted, false));
    }
}

#[test]
fn a_program_of_the_commits_is_never_started() {
    let world = World::new();
    world.first();
    let ran = world.at("ran");
    let check = format!("#!/bin/sh\ntouch {}\n", ran.display());
    let own = "linters: [{name: ./ci/check}]\n";
    let own = world.commit(&[("ci/check", &check), ("lint.yaml", own)]);
    let mut service = world.service(&world.in_the_image(), "accept: repo");
    let text = service.ask(&own).unwrap().text();
    let why = "NOT LOOKED [./ci/check]: the server has no ./ci/check\n";
    assert!(
        text.starts_with("INCOMPLETE") && text.contains(why),
        "{text}"
    );
    let args = "linters: [{name: fails, args: [ci/check]}]\n";
    let args = world.commit(&[("lint.yaml", args)]);
    let refused = format!("{:#}", service.ask(&args).unwrap_err());
    assert!(
        refused.contains("takes no arguments from a repository"),
        "{refused}"
    );
    assert!(!ran.exists());
}

#[test]
fn a_tool_has_its_files_and_a_repository_adds_and_takes_away() {
    let world = World::new();
    world.first();
    world.commit(&[
        ("sub/c.txt", "c\n"),
        ("jobs/one", "1\n"),
        ("jobs/deep/two", "2\n"),
        ("x.txt.md", "x\n"),
        ("top/x{1}", "x\n"),
    ]);
    // Another content each time, so that nothing is known from before.
    let mut n = 0;
    let mut taken = |more: &str| {
        n += 1;
        for path in ["a.txt", "b.txt", "sub/c.txt", "jobs/one", "jobs/deep/two"] {
            world.commit(&[(path, &format!("{path} {n}\n"))]);
        }
        let rules = format!("{RULES}{more}");
        let commit = world.commit(&[("lint.yaml", &rules), ("n.md", &format!("{n}\n"))]);
        let mut service = world.service(&world.in_the_image(), "accept: repo");
        let said = service.ask(&commit).unwrap();
        assert_eq!(word(&said), "PASSED", "{}", said.text());
        world.looked().join(" ")
    };
    assert_eq!(taken(""), "./a.txt ./b.txt ./sub/c.txt");
    let one = "  include: [\"jobs/*\"]\n";
    assert_eq!(taken(one), "./a.txt ./b.txt ./jobs/one ./sub/c.txt");
    let both = "  include: [\"jobs/**\"]\n  exclude: [\"a{,.old}.txt\", \"b.txt\", \"sub/**\"]\n";
    assert_eq!(taken(both), "./jobs/deep/two ./jobs/one");
    let none = "  exclude: [\"**\"]\n";
    assert_eq!(taken(none), "");
}

#[test]
fn a_commit_can_ask_for_a_version_and_gets_the_first_without() {
    let world = World::new();
    world.first();
    let finder = world.at("finder");
    let tool = |v: &str| {
        let entry = FINDER.replace("1.0", v);
        format!("- {{{entry}program: {}}}\n", finder.display())
    };
    let tools = tool("1.1") + &tool("1.0");
    let mut service = world.service(&tools, "accept: repo");
    for (version, by) in [("", "1.1"), ("  version: \"1.0\"\n", "1.0")] {
        let rules = RULES.replace("  version: \"1.0\"\n", version);
        // The same file for both, so that the last round has something to commit too.
        let commit = world.commit(&[("lint.yaml", &rules), ("c.txt", &format!("{by}\n"))]);
        let text = service.ask(&commit).unwrap().text();
        assert!(
            text.contains(&format!("looked: finder {by}, 3 looks")),
            "{text}"
        );
    }
}

#[test]
fn a_profile_is_for_a_repository_without_rules_or_one_that_isnt_asked() {
    let world = World::new();
    let ruled = world.first();
    let bare = world.commit(&[("lint.yaml", "")]);
    let by = |how: &str, commit: &str| {
        let mut service = world.service(&world.in_the_image(), how);
        service.ask(commit).map(|said| said.text())
    };
    let own = by("accept: repo, profile: plain", &ruled).unwrap();
    assert!(own.contains("by its own lint.yaml\n"), "{own}");
    for (how, commit) in [
        ("accept: repo, profile: plain", &bare),
        ("accept: none, profile: plain", &bare),
        ("accept: none, profile: plain", &ruled),
    ] {
        let said = by(how, commit).unwrap();
        assert!(said.contains("by the server's profile plain"), "{said}");
        assert!(said.contains("looked: finder 1.0, "), "{said}");
    }
    let none = format!("{:#}", by("accept: repo", &bare).unwrap_err());
    assert!(none.contains("no lint.yaml"), "{none}");
    // A link to rules is none, and doesn't pass for a repository without them.
    std::os::unix::fs::symlink("a.txt", world.repo().join("lint.yaml")).unwrap();
    let link = world.commit(&[]);
    let link = format!(
        "{:#}",
        by("accept: repo, profile: plain", &link).unwrap_err()
    );
    assert!(link.contains("is no file"), "{link}");
}

#[test]
fn a_tool_that_the_server_hasnt_got_didnt_look() {
    let world = World::new();
    world.first();
    let other = world.commit(&[("lint.yaml", &RULES.replace("1.0", "2.0"))]);
    let mut service = world.service(&world.in_the_image(), "accept: repo");
    for _ in 0..2 {
        let said = service.ask(&other).unwrap();
        assert_eq!((word(&said).as_str(), said.recorded), ("INCOMPLETE", false));
        let why = "NOT LOOKED [finder]: the server has no finder 2.0\n";
        assert!(said.text().contains(why), "{}", said.text());
    }
}

#[test]
fn a_tool_is_fetched_once_and_only_as_its_sum_says() {
    let world = World::new();
    let program = std::fs::read(world.at("finder")).unwrap();
    let first = world.first();
    let next = world.commit(&[("c.md", "c\n")]);
    let tar = world.at("tar");
    std::fs::create_dir(world.at("finder-1.0")).unwrap();
    std::fs::copy(world.at("finder"), world.at("finder-1.0/finder-linux")).unwrap();
    let mut made = Command::new("tar");
    let made = made
        .arg("-C")
        .arg(world.dir.path())
        .arg("-czf")
        .arg(&tar)
        .arg("finder-1.0")
        .status();
    assert!(made.unwrap().success());
    let tar = std::fs::read(tar).unwrap();

    for (body, path) in [(program, ""), (tar, "path: finder-1.0/finder-linux, ")] {
        _ = std::fs::remove_dir_all(world.at("data"));
        let web = Web::new(body.clone());
        let tool = |sum: &str| {
            let url = &web.url;
            format!("- {{{FINDER}{path}url: \"{url}\", sha256: \"{sum}\"}}")
        };
        let mut wrong = world.service(&tool(&"0".repeat(64)), "accept: repo");
        let said = wrong.ask(&first).unwrap();
        assert_eq!(word(&said), "INCOMPLETE");
        assert!(said.text().contains("has the sha256"), "{}", said.text());
        assert!(world.looked().is_empty());
        drop(wrong);

        let before = web.asked();
        let right = tool(&sha256(&body));
        for commit in [&first, &next] {
            let said = world.service(&right, "accept: repo").ask(commit).unwrap();
            assert_eq!(word(&said), "PASSED", "{}", said.text());
        }
        assert_eq!(web.asked(), before + 1);
        assert_eq!(world.looked().len(), 2);

        // What is kept isn't believed either.
        let kept = world.at("data/store/content").join(sha256(&body));
        std::fs::write(&kept, "#!/bin/sh\nexit 0\n").unwrap();
        let bad = world.commit(&[("a.txt", "BAD\n")]);
        let said = world.service(&right, "accept: repo").ask(&bad).unwrap();
        assert_eq!(word(&said), "FAILED");
        assert_eq!(
            (web.asked(), std::fs::read(&kept).unwrap()),
            (before + 2, body)
        );
        world.looked();
        world.commit(&[("a.txt", "a\n")]);
    }
}

/// A record goes by the tools too.
#[test]
fn another_tool_is_another_answer() {
    let world = World::new();
    let first = world.first();
    let ask = || {
        let mut service = world.service(&world.in_the_image(), "accept: repo");
        service.ask(&first).unwrap().recorded
    };
    assert_eq!([ask(), ask()], [false, true]);
    let mut finder = std::fs::read_to_string(world.at("finder")).unwrap();
    finder.push_str("# newer\n");
    std::fs::write(world.at("finder"), finder).unwrap();
    assert_eq!([ask(), ask()], [false, true]);
}

/// Its program can be a few lines that start what is elsewhere.
#[test]
fn what_a_tool_reads_is_part_of_it() {
    let world = World::new();
    let first = world.first();
    let its = world.at("its/deep");
    std::fs::create_dir_all(&its).unwrap();
    let ask = |text: &str| {
        std::fs::write(its.join("part"), text).unwrap();
        let reads = format!("reads: [{}]", world.at("its").display());
        let mut service = world.service(&with_entry(&world, &reads), "accept: repo");
        service.ask(&first).unwrap().recorded
    };
    assert_eq!(["1", "1", "2"].map(ask), [false, true, false]);
}

/// As in CI, where its exit is all that counts.
#[test]
fn a_linter_that_only_warns_passes() {
    let world = World::new();
    world.first();
    let commit = world.commit(&[("lint.yaml", &with("warns"))]);
    let reads = "answers: pattern, pattern: '^(?<file>.+?):(?<line>\\d+):(?<message>.*)$', ";
    let tools = (world.in_the_image()).replace("name: warns, ", &format!("name: warns, {reads}"));
    let said = world.service(&tools, "accept: repo").ask(&commit).unwrap();
    assert_eq!(word(&said), "PASSED", "{}", said.text());
}

/// Whatever a commit names. Only the server's config can let a tool read more.
#[test]
fn a_linter_gets_to_nothing_outside_its_checkout() {
    let world = World::new();
    world.first();
    let there = world.at("login");
    std::fs::write(&there, "SECRET\n").unwrap();
    std::os::unix::fs::symlink(&there, world.repo().join("link")).unwrap();
    world.program("follows", FOLLOWS);
    let rules = "linters: [{name: follows}]\n";
    let names = format!("{}\n", there.display());
    let commit = world.commit(&[
        ("lint.yaml", rules),
        ("names.txt", &names),
        ("run", "#!/bin/sh\necho STARTED\n"),
    ]);

    let ask = |more: &str| {
        let program = world.at("follows");
        let entry = format!("files: [\"names.txt\"], program: {}", program.display());
        let tools = format!(
            "{}- {{name: follows, version: \"1\", {entry}{more}}}\n",
            world.in_the_image()
        );
        let text = world
            .service(&tools, "accept: repo")
            .ask(&commit)
            .unwrap()
            .text();
        assert_eq!(std::fs::read_to_string(&there).unwrap(), "SECRET\n");
        text
    };
    let text = ask("");
    assert!(
        text.starts_with("FAILED") && text.contains("\nmine [follows]\n"),
        "{text}"
    );
    assert!(
        !text.contains("SECRET") && !text.contains("STARTED") && !text.contains("PATH="),
        "{text}"
    );
    assert_eq!(text.matches("Permission denied").count(), 7, "{text}");

    let text = ask(&format!(", reads: [{}]", there.display()));
    assert_eq!(text.matches("SECRET").count(), 2, "{text}");
    assert_eq!(text.matches("Permission denied").count(), 5, "{text}");
}

/// The kernel takes 16 of these limits from a thread, and refuses the next.
#[test]
fn a_linter_that_cant_be_shut_in_isnt_started() {
    let world = World::new();
    let first = world.first();
    let mut service = world.service(&world.in_the_image(), "accept: repo");
    let ask = |service: &mut Service| service.ask(&first).unwrap();
    let said = std::thread::scope(|scope| {
        let full = scope.spawn(|| {
            for _ in 0..16 {
                let limit = Ruleset::default()
                    .handle_access(AccessFs::MakeBlock)
                    .unwrap();
                limit.create().unwrap().restrict_self().unwrap();
            }
            ask(&mut service)
        });
        full.join().unwrap()
    });
    let text = said.text();
    assert!(text.starts_with("INCOMPLETE") && !said.recorded, "{text}");
    assert!(
        text.contains("isn't started, as it can't be shut in: "),
        "{text}"
    );
    assert!(world.looked().is_empty());
    // It was that thread's trouble alone, and nothing of it was kept.
    assert_eq!(word(&ask(&mut service)), "PASSED");
}

#[test]
fn a_linter_that_fails_didnt_look_and_isnt_recorded() {
    let world = World::new();
    world.first();
    let failing = world.commit(&[("lint.yaml", &with("fails")), ("nul.txt", "a\0b\n")]);
    let mut service = world.service(&world.in_the_image(), "accept: repo");
    for _ in 0..2 {
        let said = service.ask(&failing).unwrap();
        let text = said.text();
        assert!(text.starts_with("INCOMPLETE") && !said.recorded, "{text}");
        assert!(text.contains("[fails]: it failed with 3: broken\n"));
        assert!(text.contains("NOT LOOKED at nul.txt [finder]: it has a NUL"));
    }
}

/// The server's environment can have a login in it.
#[test]
fn a_linter_sees_the_commit_and_nothing_of_the_servers() {
    let world = World::new();
    world.first();
    let commit = world.commit(&[
        ("lint.yaml", &with("tells")),
        (".gitattributes", "*.txt eol=crlf\n"),
        ("x.txt", "x\n"),
    ]);
    let mut service = world.service(&world.in_the_image(), "accept: repo");
    let text = service.ask(&commit).unwrap().text();
    assert!(
        text.contains("HOME LANG PATH PWD TMPDIR x [tells]\n")
            || text.contains("HOME LANG OLDPWD PATH PWD TMPDIR x [tells]\n"),
        "{text}"
    );
}

#[test]
fn what_isnt_there_is_said() {
    let world = World::new();
    let first = world.first();
    let mut service = world.service(&world.in_the_image(), "accept: repo");
    for (hash, why) in [
        (&first[..12], "all 40 digits"),
        (
            &"0".repeat(40),
            "is in none of other, source: is it pushed?",
        ),
        ("--upload-pack=x", "all 40 digits"),
    ] {
        let said = format!("{:#}", service.ask(hash).unwrap_err());
        assert!(said.contains(why), "{said}");
    }
    // A commit that came after the first look is found.
    let next = world.commit(&[("c.txt", "c\n")]);
    assert_eq!(word(&service.ask(&next).unwrap()), "PASSED");
    // Without the source, what is here already is answered, and the rest says why not.
    std::fs::rename(world.repo(), world.at("away")).unwrap();
    assert!(service.ask(&next).unwrap().recorded);
    let said = format!("{:#}", service.ask(&"1".repeat(40)).unwrap_err());
    assert!(said.contains("source can't be fetched"), "{said}");
}

/// What a linter leaves behind is in nobody's way.
#[test]
fn a_commit_cant_block_the_next() {
    let world = World::new();
    world.first();
    let one = world.commit(&[("lint.yaml", &with("leaves"))]);
    let two = world.commit(&[("c.txt", "c\n")]);
    let mut service = world.service(&world.in_the_image(), "accept: repo");
    for commit in [&one, &two] {
        // That it wrote is all: it found none of the other's, as it would fail then.
        let text = service.ask(commit).unwrap().text();
        assert!(text.starts_with("INCOMPLETE"), "{text}");
        assert!(
            text.contains("[finder, leaves]: one of them wrote"),
            "{text}"
        );
        assert_eq!(text.matches("NOT LOOKED").count(), 1, "{text}");
    }
    let plain = world.commit(&[("lint.yaml", RULES)]);
    assert_eq!(word(&service.ask(&plain).unwrap()), "PASSED");
}

type Objects = Arc<Mutex<BTreeMap<String, Vec<u8>>>>;

/// As much of S3 as is asked of it here, for calls that are signed.
fn bucket() -> (String, Objects) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let objects = Objects::default();
    let kept = objects.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = BufReader::new(stream.unwrap());
            let (mut first, mut length) = (String::new(), 0);
            stream.read_line(&mut first).unwrap();
            loop {
                let mut line = String::new();
                stream.read_line(&mut line).unwrap();
                let line = line.trim().to_ascii_lowercase();
                if let Some(n) = line.strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
                if line.is_empty() {
                    break;
                }
            }
            let mut body = vec![0; length];
            stream.read_exact(&mut body).unwrap();
            let mut words = first.split(' ');
            let (method, path) = (words.next().unwrap(), words.next().unwrap());
            let (path, query) = path.split_once('?').unwrap();
            let signed = query.contains("X-Amz-Signature=") && query.contains("Credential=me%2F");
            let (status, body) = match (method, signed) {
                (_, false) => ("403 Forbidden", vec![]),
                ("PUT", _) => {
                    kept.lock().unwrap().insert(path.into(), body);
                    ("200 OK", vec![])
                }
                _ => match kept.lock().unwrap().get(path) {
                    Some(body) => ("200 OK", body.clone()),
                    None => ("404 Not Found", vec![]),
                },
            };
            let head = format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\n", body.len());
            let stream = stream.get_mut();
            _ = stream.write_all(format!("{head}connection: close\r\n\r\n").as_bytes());
            _ = stream.write_all(&body);
        }
    });
    (url, objects)
}

fn s3(url: &str, login: &str) -> Bucket {
    let config = format!("store: {{url: \"{url}\", region: here, bucket: lint}}");
    let at = Config::read(&config).unwrap().store.unwrap();
    Bucket::new(&at, login).unwrap()
}

#[test]
fn with_a_bucket_a_new_server_has_the_tools_and_the_answers() {
    let world = World::new();
    let first = world.first();
    let next = world.commit(&[("b.txt", "BAD\n")]);
    let program = std::fs::read(world.at("finder")).unwrap();
    let web = Web::new(program.clone());
    let (url, sum) = (&web.url, sha256(&program));
    let tool = format!("- {{{FINDER}url: \"{url}\", sha256: {sum}}}");
    let (url, objects) = bucket();
    let ask = |commit: &str| {
        // Nothing is left of the last one's disk.
        _ = std::fs::remove_dir_all(world.at("data"));
        let store = Box::new(s3(&url, "me secret\n"));
        let mut service = world.service_with(&tool, "accept: repo", store);
        let said = service.ask(commit).unwrap();
        (word(&said), said.recorded)
    };
    assert_eq!(ask(&first), ("PASSED".into(), false));
    assert_eq!(ask(&first), ("PASSED".into(), true));
    assert_eq!(ask(&next), ("FAILED".into(), false));
    assert_eq!(web.asked(), 1);
    let names: Vec<_> = objects.lock().unwrap().keys().cloned().collect();
    assert_eq!(names.len(), 5, "{names:?}");
    assert_eq!(names[2], format!("/lint/content/{sum}"));
    assert!(names[..2].iter().all(|n| n.starts_with("/lint/answers/")));
    assert!(names[3..].iter().all(|n| n.starts_with("/lint/marks/")));
}

#[test]
fn without_its_store_the_server_goes_on_and_no_error_has_a_signature() {
    let world = World::new();
    let first = world.first();
    let gone = TcpListener::bind("127.0.0.1:0").unwrap().local_addr();
    let gone = format!("http://{}", gone.unwrap());
    let (refusing, _) = bucket();
    for (url, login) in [(&gone, "me secret"), (&refusing, "you secret")] {
        let store = s3(url, login);
        for e in [
            store.get(Kind::Answer, "a1").unwrap_err(),
            store.put(Kind::Answer, "a1", b"x").unwrap_err(),
        ] {
            let e = format!("{e:#}");
            assert!(e.contains("answers/a1") && !e.contains("X-Amz"), "{e}");
        }
        let image = world.in_the_image();
        let mut service = world.service_with(&image, "accept: repo", Box::new(store));
        let said = service.ask(&first).unwrap();
        assert_eq!((word(&said).as_str(), said.recorded), ("PASSED", false));
    }
}

/// Counts how often it is asked, and has nothing to say.
struct Broken(Arc<AtomicUsize>);

impl Store for Broken {
    fn get(&self, _: Kind, _: &str) -> anyhow::Result<Option<Vec<u8>>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        anyhow::bail!("broken")
    }

    fn put(&self, kind: Kind, key: &str, _: &[u8]) -> anyhow::Result<()> {
        self.get(kind, key).map(|_| ())
    }
}

/// Each time could take as long as a call may.
#[test]
fn a_store_that_fails_is_asked_once_for_a_commit() {
    let world = World::new();
    let first = world.first();
    let next = world.commit(&[("c.txt", "c\n")]);
    let asked = Arc::new(AtomicUsize::new(0));
    let store = Box::new(Broken(asked.clone()));
    let mut service = world.service_with(&world.in_the_image(), "accept: repo", store);
    for (n, commit) in [&first, &next].into_iter().enumerate() {
        assert_eq!(word(&service.ask(commit).unwrap()), "PASSED");
        assert_eq!(asked.load(Ordering::SeqCst), n + 1);
    }
}

#[test]
fn a_directory_lets_go_what_is_old_but_no_tool() {
    let world = World::new();
    let at = world.at("data/store");
    let store = Directory::new(at.clone()).unwrap();
    let kinds = [Kind::Content, Kind::Answer, Kind::Marks];
    for kind in kinds {
        store.put(kind, "a1", b"old").unwrap();
        store.put(kind, "a2", b"new").unwrap();
    }
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(31 * 86400);
    for kind in ["content", "answers", "marks"] {
        let file = std::fs::File::options();
        let file = (file.clone().write(true)).open(at.join(kind).join("a1"));
        file.unwrap().set_modified(old).unwrap();
    }
    let store = Directory::new(at).unwrap();
    let there = |key| kinds.map(|kind| store.get(kind, key).unwrap().is_some());
    assert_eq!(there("a1"), [true, false, false]);
    assert_eq!(there("a2"), [true, true, true]);
}

/// After a tool nothing in the checkout is what git made, its own directory neither.
#[test]
fn what_a_tool_wrote_is_seen_without_git() {
    let world = World::new();
    world.first();
    let ran = world.at("ran");
    for tool in ["plants", "forges", "empties"] {
        let files = [
            ("lint.yaml", &with(tool)[..]),
            ("ran.txt", ran.to_str().unwrap()),
        ];
        let commit = world.commit(&files);
        let mut service = world.service(&world.in_the_image(), "accept: repo");
        let said = service.ask(&commit).unwrap();
        assert_eq!(word(&said), "INCOMPLETE", "{tool}: {}", said.text());
        assert!(said.text().contains("wrote in the checkout"), "{tool}");
        assert!(!ran.exists(), "{tool} got a program started");
    }
}

/// Where the kernel can: from Linux 6.12 on.
#[test]
fn a_linter_can_send_the_server_no_signal() {
    let scoped = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .scope(Scope::Signal);
    if scoped.is_err() {
        return;
    }
    let world = World::new();
    world.first();
    let server = std::process::id().to_string();
    let files = [("lint.yaml", &with("signals")[..]), ("server.txt", &server)];
    let commit = world.commit(&files);
    let mut service = world.service(&world.in_the_image(), "accept: repo");
    let said = service.ask(&commit).unwrap();
    assert_eq!(word(&said), "PASSED", "{}", said.text());
}

/// The tools, with more in the finder's entry.
fn with_entry(world: &World, more: &str) -> String {
    let entry = format!("name: finder, {more}, ");
    world.in_the_image().replace("name: finder, ", &entry)
}

#[test]
fn a_file_that_was_clean_isnt_looked_at_again_until_something_differs() {
    let world = World::new();
    world.first();
    let ask = |tools: &str, files: &[(&str, &str)]| {
        // Another process each time: what is known is in the store.
        let commit = world.commit(files);
        let said = world.service(tools, "accept: repo").ask(&commit).unwrap();
        (word(&said), world.looked().join(" "))
    };
    let tools = with_entry(&world, "config: [.rules]");
    let new = |files: &[(&str, &str)]| ask(&tools, files);
    let passed = |files: &str| ("PASSED".to_string(), files.to_string());
    let failed = |files: &str| ("FAILED".to_string(), files.to_string());

    assert_eq!(new(&[("c.md", "c\n")]), passed("./a.txt ./b.txt"));
    assert_eq!(new(&[("a.txt", "other\n")]), passed("./a.txt"));
    // Its name can say what it is, and its directory which settings it has.
    let moved = [("a.txt", ""), ("z/a.txt", "other\n")];
    assert_eq!(new(&moved), passed("./z/a.txt"));
    // With a finding none of its batch is taken for clean.
    let bad = [("b.txt", "BAD\n"), ("c.txt", "c\n")];
    assert_eq!(new(&bad), failed("./b.txt ./c.txt"));
    assert_eq!(new(&[("d.md", "d\n")]), failed("./b.txt ./c.txt"));
    assert_eq!(new(&[("b.txt", "b\n")]), passed("./b.txt ./c.txt"));
    // Its settings, also those behind a link; its entry; itself.
    let all = "./b.txt ./c.txt ./z/a.txt";
    assert_eq!(new(&[(".rules", "x\n")]), passed(all));
    std::os::unix::fs::symlink("../set.md", world.repo().join("z/.rules")).unwrap();
    assert_eq!(new(&[("set.md", "x\n")]), passed(all));
    assert_eq!(new(&[("set.md", "y\n")]), passed(all));
    let entry = with_entry(&world, "config: [.other]");
    assert_eq!(ask(&entry, &[("d.md", "e\n")]), passed(all));
    let mut finder = std::fs::read_to_string(world.at("finder")).unwrap();
    finder.push_str("# newer\n");
    std::fs::write(world.at("finder"), finder).unwrap();
    assert_eq!(new(&[("d.md", "f\n")]), passed(all));
    // Though nobody asked for the commits between.
    for n in 0..3 {
        world.commit(&[("d.md", &format!("{n}\n"))]);
    }
    assert_eq!(new(&[("c.txt", "cc\n")]), passed("./c.txt"));
}

/// Its arguments and its scope are the variant's, and what is known of the one is not of the other.
#[test]
fn a_variant_is_a_tool_of_its_own() {
    let world = World::new();
    let port = listen(world.given.clone()).to_string();
    world.program("args", &ARGS.replace("PORT", &port));
    let at = world.at("args");
    let of = "args: [-a, -b], variants: {x: {args: [-x], scope: set}, z: {args: []}}";
    let files = "files: [\"*.txt\"]";
    let entry = format!(
        "- {{name: args, version: \"1\", {files}, {of}, program: {}}}\n",
        at.display()
    );
    let tools = world.in_the_image() + &entry;
    world.first();
    let mut service = world.service(&tools, "accept: repo");
    let mut started = |name: &str, a: &str| {
        let rules = format!("linters:\n- name: {name}\n");
        let commit = world.commit(&[("lint.yaml", &rules), ("a.txt", a), ("n.md", name)]);
        let text = service.ask(&commit).unwrap().text();
        (text, world.looked().join("\n"))
    };
    assert_eq!(started("args", "1\n").1, "-a -b -- ./a.txt ./b.txt");
    let (text, log) = started("args[x]", "1\n");
    assert_eq!(log, "-x -- ./a.txt ./b.txt");
    assert!(text.contains("looked: args[x] 1, 2 looks\n"), "{text}");
    assert_eq!(started("args[z]", "1\n").1, "-- ./a.txt ./b.txt");
    assert_eq!(started("args[z]", "2\n").1, "-- ./a.txt");
    assert_eq!(started("args[x]", "2\n").1, "-x -- ./a.txt ./b.txt");
    for name in ["args[no]", "args[x,z]", "args[]"] {
        let (text, log) = started(name, "2\n");
        let variant = name.trim_start_matches("args[").trim_end_matches(']');
        let why = format!("[{name}]: the server has no variant {variant:?} of args 1\n");
        assert!(text.contains(&why) && log.is_empty(), "{text}");
    }
}

#[test]
fn one_linters_failure_leaves_anothers_clean_files() {
    let world = World::new();
    world.first();
    let commit = world.commit(&[("lint.yaml", &with("fails"))]);
    let mut service = world.service(&world.in_the_image(), "accept: repo");
    for looked in [2, 0] {
        assert_eq!(word(&service.ask(&commit).unwrap()), "INCOMPLETE");
        assert_eq!(world.looked().len(), looked);
    }
}

#[test]
fn a_set_is_looked_at_whole_or_not_at_all() {
    let world = World::new();
    world.first();
    let mut service = world.service(&with_entry(&world, "scope: set, batch: 1"), "accept: repo");
    let mut new = |files: &[(&str, &str)]| {
        let said = service.ask(&world.commit(files)).unwrap();
        (word(&said), world.looked().join(" "))
    };
    let passed = |files: &str| ("PASSED".to_string(), files.to_string());
    let failed = |files: &str| ("FAILED".to_string(), files.to_string());
    // In batches of one, so that one can be clean where another isn't.
    let both = "./a.txt ./b.txt";
    assert_eq!(new(&[("c.md", "b\n")]), passed(both));
    assert_eq!(new(&[("c.md", "c\n")]), passed(""));
    assert_eq!(new(&[("b.txt", "bb\n")]), passed(both));
    assert_eq!(new(&[("b.txt", "BAD\n")]), failed(both));
    assert_eq!(new(&[("c.md", "d\n")]), failed(both));
    assert_eq!(new(&[("b.txt", "b\n")]), passed(both));
    assert_eq!(
        new(&[("b.txt", ""), ("z.txt", "b\n")]),
        passed("./a.txt ./z.txt")
    );
}

/// A linter could make a bad file good before another looks at it.
#[test]
fn nothing_counts_as_clean_that_a_linter_wrote_over() {
    let world = World::new();
    world.first();
    let hides = RULES.replace("linters:\n", "linters:\n- name: hides\n");
    let mut service = world.service(&world.in_the_image(), "accept: repo");
    let hidden = world.commit(&[("lint.yaml", &hides), ("b.txt", "BAD\n")]);
    for _ in 0..2 {
        let said = service.ask(&hidden).unwrap();
        let text = said.text();
        assert!(text.starts_with("INCOMPLETE") && !said.recorded, "{text}");
        assert!(text.contains("NOT LOOKED [hides, finder]: one of them wrote"));
    }
    let plain = world.commit(&[("lint.yaml", RULES)]);
    assert_eq!(word(&service.ask(&plain).unwrap()), "FAILED");
    assert!(world.looked().contains(&"./a.txt".to_string()));
}
