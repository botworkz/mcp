//! The answer for a commit, and the record of it.

use anyhow::{bail, ensure, Context};
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use tracing::warn;

use crate::answer::{Answer, NotLooked};
use crate::config::{Accept, Config, Repo, Tool};
use crate::rules::{Linter, Rules, FILE};
use crate::run::{look, At, Start};
use crate::store::{Kind, Store};
use crate::tools::{ready, sum, Ready};
use crate::tree::Tree;

/// So long a linter may take over one batch.
const LIMIT: Duration = Duration::from_secs(120);
/// So long all of them may take, over one commit. Whoever asks next waits for it.
const ALL: Duration = Duration::from_secs(600);
/// So many commits before one are asked for a linter's marks, at the most.
const BEFORE: &str = "16";
/// So long git may take, in seconds.
const GIT: &str = "120";
/// And so long over a repository's first fetch, which is all of it.
const FIRST: &str = "1800";
/// A file in a repository's copy that is there once that is done.
const WHOLE: &str = "whole";
/// So long after one look in all the repositories comes the next, whatever is asked for.
const APART: Duration = Duration::from_secs(1);
/// Where a repository's refs are kept: apart, as a branch can have a commit's hash for its name.
const REFS: &str = "refs/fetched";
/// Each file as it is in the commit, whatever its .gitattributes say. This goes before them.
const ATTRIBUTES: &str = "* -text -ident -filter !eol !working-tree-encoding\n";

/// What is said of a commit, and kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Said {
    pub repo: String,
    pub commit: String,
    /// The server's profile that was the rules. None: the commit's own were.
    pub profile: Option<String>,
    pub answer: Answer,
    /// It is the record's, and nothing was run for it.
    #[serde(skip)]
    pub recorded: bool,
}

impl Said {
    /// The verdict first, then by which rules, then what was found.
    pub fn text(&self) -> String {
        let rules = match &self.profile {
            Some(profile) => format!("the server's profile {profile}"),
            None => format!("its own {FILE}"),
        };
        let when = if self.recorded { ", on record" } else { "" };
        format!(
            "{} {} {} by {rules}{when}\n{}",
            self.answer.verdict(),
            self.repo,
            self.commit,
            self.answer.text()
        )
    }
}

pub struct Service {
    config: Config,
    store: Box<dyn Store>,
    /// Of this process alone, and made again by the next.
    scratch: PathBuf,
    at_once: usize,
    /// The store failed in this ask, and isn't asked again: each time could take a while.
    down: Cell<bool>,
    /// When the repositories were last fetched.
    fetched: Cell<Option<Instant>>,
    /// The sum of this program: what an older one said doesn't count, as a fault may be mended.
    me: String,
}

impl Service {
    pub fn new(config: Config, data: PathBuf, store: Box<dyn Store>) -> anyhow::Result<Self> {
        // What a stopped server left there is nobody's.
        let scratch = data.join("scratch");
        _ = std::fs::remove_dir_all(&scratch);
        for dir in ["repos", "tools", "work"] {
            let dir = scratch.join(dir);
            std::fs::create_dir_all(&dir).with_context(|| dir.display().to_string())?;
        }
        Ok(Self {
            config,
            store,
            scratch: scratch.canonicalize()?,
            at_once: std::thread::available_parallelism().map_or(1, usize::from),
            down: Cell::new(false),
            fetched: Cell::new(None),
            me: sum([std::fs::read("/proc/self/exe").context("its own program")?]),
        })
    }

    /// One at a time: whoever asks second for the same commit gets the first one's record.
    pub fn ask(&mut self, commit: &str) -> anyhow::Result<Said> {
        ensure!(
            commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_hexdigit()),
            "a commit's whole hash is wanted, all 40 digits"
        );
        let commit = commit.to_ascii_lowercase();
        self.down.set(false);
        let (repo, bare) = self.find(&commit)?;
        let (profile, linters) = (self.rules(repo, &bare, &commit))
            .with_context(|| format!("{} {commit}", repo.name))?;

        let mut sums = vec![self.me.clone(), format!("{profile:?}{linters:?}")];
        let (mut starts, mut goes_by) = (Vec::new(), Vec::new());
        for linter in &linters {
            let tool = self.config.tool(linter);
            let ready = self.ready(&tool);
            let its = ready.as_ref().map_or("", |ready| &ready.sum);
            // All that a linter's marks go by, beside the files.
            goes_by.push(sum([&self.me, its]));
            sums.push(its.to_string());
            starts.push(Start {
                linter,
                tool: tool.ok(),
                ready,
                clean: BTreeSet::new(),
            });
        }

        sums.push(format!("{} {commit}", repo.name));
        let key = sum(sums);
        // One that can't be read is made again.
        let kept = self.kept(Kind::Answer, &key);
        if let Some(said) = kept.and_then(|kept| serde_json::from_slice::<Said>(&kept).ok()) {
            return Ok(Said {
                recorded: true,
                ..said
            });
        }

        // A new directory each time, so that nothing the last one left is in the way.
        let work = tempfile::tempdir_in(self.scratch.join("work"))?;
        let tree = work.path().join("tree");
        let marks = |of: &str, commit: &str| sum([of, commit]);
        let before = ["rev-list", "--max-count", BEFORE, &commit];
        let before = String::from_utf8(git(&bare, &before)?)?;
        for (start, of) in starts.iter_mut().zip(&goes_by) {
            let mut all = before.lines().map(|c| self.marks(&marks(of, c)));
            start.clean = all.find_map(|marks| marks).unwrap_or_default();
        }

        checkout(&bare, &tree, &commit)?;
        let paths = git(&tree, &["ls-files", "-z"])?;
        let home = work.path().join("home");
        std::fs::create_dir(&home)?;
        let read = Tree::read(&tree, &paths)?;
        let at = At {
            tree: &read,
            home: home.clone(),
            env: vec![
                ("PATH", std::env::var_os("PATH").unwrap_or_default()),
                ("HOME", home.clone().into()),
                // It can write to no other, /tmp neither.
                ("TMPDIR", home.clone().into()),
                ("LANG", "C.UTF-8".into()),
            ],
            limit: LIMIT,
            until: Instant::now() + ALL,
            at_once: self.at_once,
        };
        let mut answer = look(&at, &mut starts);
        // One linter can write what another looks at: then nobody knows what that one saw, and the
        // marks are those of the files before.
        let same = read.is_as_it_was();
        if !same {
            let names: Vec<_> = starts.iter().map(|s| s.linter.name.as_str()).collect();
            answer.not_looked_at.push(NotLooked {
                linter: names.join(", "),
                files: vec![],
                why: "one of them wrote in the checkout, so it wasn't the commit any more".into(),
            });
        }
        for (start, of) in starts.iter().zip(&goes_by) {
            if same && !start.clean.is_empty() {
                let clean: Vec<_> = start.clean.iter().map(String::as_str).collect();
                self.keep(
                    Kind::Marks,
                    &marks(of, &commit),
                    clean.join("\n").as_bytes(),
                );
            }
        }
        let said = Said {
            repo: repo.name.clone(),
            commit,
            profile,
            answer,
            recorded: false,
        };
        // A linter that failed may not the next time.
        if said.answer.not_looked_at.is_empty() {
            self.keep(Kind::Answer, &key, &serde_json::to_vec(&said)?);
        }
        Ok(said)
    }

    fn kept(&self, kind: Kind, key: &str) -> Option<Vec<u8>> {
        if self.down.get() {
            return None;
        }
        self.store.get(kind, key).unwrap_or_else(|e| {
            warn!("nothing from the store: {e:#}");
            self.down.set(true);
            None
        })
    }

    fn keep(&self, kind: Kind, key: &str, value: &[u8]) {
        if self.down.get() {
            return;
        }
        if let Err(e) = self.store.put(kind, key, value) {
            warn!("it isn't kept: {e:#}");
            self.down.set(true);
        }
    }

    fn marks(&self, key: &str) -> Option<BTreeSet<String>> {
        let kept = String::from_utf8(self.kept(Kind::Marks, key)?).ok()?;
        Some(kept.lines().map(str::to_string).collect())
    }

    /// The commit's own rules or a profile, and the profile's name.
    fn rules(
        &self,
        repo: &Repo,
        bare: &Path,
        commit: &str,
    ) -> anyhow::Result<(Option<String>, Vec<Linter>)> {
        if repo.accept == Accept::Repo {
            let its = ["ls-tree", "-z", "--full-tree", commit, "--", FILE];
            let its = git(bare, &its)?;
            // A link's text is a path, and no rules.
            if its.starts_with(b"100") {
                let text = git(bare, &["cat-file", "blob", &format!("{commit}:{FILE}")])?;
                let text = String::from_utf8(text).with_context(|| format!("its {FILE}"))?;
                let rules = Rules::read(&text).with_context(|| format!("its {FILE}"))?;
                return Ok((None, rules.linters));
            }
            ensure!(its.is_empty(), "its {FILE} is no file");
        }
        let name = (repo.profile.as_ref())
            .with_context(|| format!("it has no {FILE}, and the server no profile for it"))?;
        let profile = self.config.profile(name).context("no such profile")?;
        Ok((Some(name.clone()), profile.linters.clone()))
    }

    /// What a tool is started by, or why it can't be.
    fn ready(&self, tool: &Result<Tool, String>) -> Result<Ready, String> {
        let tool = (tool.as_ref()).map_err(|what| format!("the server has no {what}"))?;
        let (name, version) = (&tool.name, &tool.version);
        ready(tool, &*self.store, &self.scratch.join("tools"))
            .map_err(|e| format!("the server can't get its {name} {version}: {e:#}"))
    }

    /// The repository that has this commit. One that is here already isn't asked for.
    fn find(&self, commit: &str) -> anyhow::Result<(&Repo, PathBuf)> {
        let all: Vec<_> = (self.config.repos.iter())
            .map(|r| {
                (
                    r,
                    self.scratch.join("repos").join(format!("{}.git", r.name)),
                )
            })
            .collect();
        ensure!(!all.is_empty(), "the server has no repository to lint");
        let has = |bare: &Path| {
            bare.join("HEAD").exists()
                && git(bare, &["cat-file", "-e", &format!("{commit}^{{commit}}")]).is_ok()
        };
        if let Some((repo, bare)) = all.iter().find(|(_, bare)| has(bare)) {
            return Ok((repo, bare.clone()));
        }
        if let Some(at) = self.fetched.get() {
            std::thread::sleep(APART.saturating_sub(at.elapsed()));
        }
        let mut wrong = Vec::new();
        for (repo, bare) in &all {
            let done = fetch(repo, bare);
            self.fetched.set(Some(Instant::now()));
            if let Err(e) = done {
                wrong.push(format!("{e:#}"));
            } else if has(bare) {
                return Ok((repo, bare.clone()));
            }
        }
        let names: Vec<_> = all.iter().map(|(r, _)| r.name.as_str()).collect();
        match wrong.is_empty() {
            true => bail!("{commit} is in none of {}: is it pushed?", names.join(", ")),
            false => bail!("{commit} isn't found, and {}", wrong.join("; ")),
        }
    }
}

/// git with no config but the repository's own copy's, and nobody to ask.
fn git(at: &Path, args: &[&str]) -> anyhow::Result<Vec<u8>> {
    git_for(GIT, at, args)
}

fn git_for(limit: &str, at: &Path, args: &[&str]) -> anyhow::Result<Vec<u8>> {
    let mut command = Command::new("timeout");
    command
        .args(["-k", "5", limit, "git", "-C"])
        .arg(at)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0");
    let ran = command.output().context("git")?;
    if !ran.status.success() {
        let why = String::from_utf8_lossy(&ran.stderr);
        bail!("git {}: {} ({})", args[0], why.trim(), ran.status);
    }
    Ok(ran.stdout)
}

/// Every ref that the address shows, and none that it doesn't any more: a branch `a` that is gone
/// would be in the way of `a/b`. What was fetched once stays, without a ref too.
fn fetch(repo: &Repo, bare: &Path) -> anyhow::Result<()> {
    if !bare.join("HEAD").exists() {
        std::fs::create_dir_all(bare)?;
        git(bare, &["init", "-q", "--bare"])?;
        git(bare, &["config", "gc.auto", "0"])?;
    }
    // Only this process works in here, so a lock is one that a killed git left.
    unlock(bare)?;
    let refs = format!("+refs/*:{REFS}/*");
    let args = ["fetch", "-q", "--prune", "--no-tags", &repo.url, &refs];
    let whole = bare.join(WHOLE);
    let limit = if whole.exists() { GIT } else { FIRST };
    git_for(limit, bare, &args).with_context(|| format!("{} can't be fetched", repo.name))?;
    std::fs::write(whole, "")?;
    Ok(())
}

fn unlock(dir: &Path) -> anyhow::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            if entry.file_name() != "objects" {
                unlock(&path)?;
            }
        } else if path.extension().is_some_and(|e| e == "lock") {
            std::fs::remove_file(&path)?;
        }
    }
    Ok(())
}

/// This commit's files and no other's.
fn checkout(bare: &Path, at: &Path, commit: &str) -> anyhow::Result<()> {
    std::fs::create_dir_all(bare.join("info"))?;
    std::fs::write(bare.join("info/attributes"), ATTRIBUTES)?;
    git(bare, &["worktree", "prune"])?;
    let path = at.to_str().context("a path that isn't UTF-8")?;
    let exactly = format!("{commit}^{{commit}}");
    git(bare, &["worktree", "add", "-q", "--detach", path, &exactly])?;
    let is = git(at, &["rev-parse", "--verify", "HEAD"])?;
    ensure!(
        is.trim_ascii_end() == commit.as_bytes(),
        "git gave another commit for {commit}"
    );
    Ok(())
}
