//! The linters over a checkout: this knows none of them by name.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{Read, Seek};
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::answer::{Answer, Finding, Looked, NotLooked};
use crate::config::{Answers, Scope, Tool};
use crate::guard;
use crate::rules::Linter;
use crate::tools::{sum, Ready};
use crate::tree::Tree;

/// So much of what a linter prints is read. One that says more isn't believed at all.
const MOST: u64 = 16 << 20;

/// A linter, its tool, and what that is started by, or why it can't be.
pub struct Start<'a> {
    pub linter: &'a Linter,
    /// None if the server hasn't got it.
    pub tool: Option<Tool>,
    pub ready: Result<Ready, String>,
    /// The marks of what it found clean before. `look` leaves those of this checkout.
    pub clean: BTreeSet<String>,
}

/// One start of a tool.
struct Job<'a> {
    tool: &'a Tool,
    ready: &'a Ready,
    files: Vec<&'a str>,
    /// Their marks, and which linter is to get them.
    marks: Vec<String>,
    of: usize,
}

/// Where the linters are started, and for how long.
pub struct At<'a> {
    pub tree: &'a Tree,
    /// A linter can write there too, and nowhere else but in the tree.
    pub home: PathBuf,
    /// All of a linter's environment. The server's own isn't for it to read.
    pub env: Vec<(&'static str, OsString)>,
    /// So long a linter may take over one batch, by coreutils' timeout.
    pub limit: Duration,
    /// After this none is started any more, and that is said.
    pub until: Instant,
    /// How many are started at once; 0 is 1.
    pub at_once: usize,
}

/// Every linter over the checkout.
pub fn look(at: &At, starts: &mut [Start]) -> Answer {
    let mut answer = Answer::default();
    let mut clean = vec![BTreeSet::new(); starts.len()];
    let mut jobs = Vec::new();
    for (of, start) in starts.iter().enumerate() {
        let linter = start.linter;
        let Some(tool) = &start.tool else {
            let why = start.ready.as_ref().err().cloned().unwrap_or_default();
            answer
                .not_looked_at
                .push(not_looked(&linter.name, &[], why));
            continue;
        };
        let takes = |path: &str| {
            (tool.files.has(path) || linter.include.has(path)) && !linter.exclude.has(path)
        };
        let means = |path: &str| tool.files.means(path) || linter.include.means(path);
        // What has a NUL is no text, but a shell runs it all the same. So a linter that would
        // take it is one that didn't look, unless it takes it as it takes any file.
        let (files, nul): (Vec<_>, Vec<_>) = (at.tree.files.iter())
            .filter(|(path, _)| takes(path))
            .partition(|(_, f)| !f.nul);
        let mut files: Vec<&str> = files.into_iter().map(|(path, _)| path.as_str()).collect();
        let nul: Vec<&str> = (nul.into_iter().map(|(path, _)| path.as_str()))
            .filter(|path| means(path))
            .collect();
        if !nul.is_empty() {
            let why = "it has a NUL in it, so it isn't text".to_string();
            answer
                .not_looked_at
                .push(not_looked(&linter.name, &nul, why));
        }
        if files.is_empty() {
            continue;
        }
        let ready = match &start.ready {
            Ok(ready) => ready,
            Err(why) => {
                let why = why.clone();
                answer
                    .not_looked_at
                    .push(not_looked(&linter.name, &files, why));
                continue;
            }
        };
        let taken = files.len();
        let marks = marks(at.tree, tool, &files);
        files.retain(|path| !start.clean.contains(&marks[path]));
        clean[of].extend(marks.values().filter(|m| start.clean.contains(*m)).cloned());
        answer.looked.push(Looked {
            linter: tool.name.clone(),
            version: tool.version.clone(),
            files: taken,
            known: taken - files.len(),
        });
        // The big ones apart from each other, as most linters' time goes by the size.
        files.sort_by_key(|path| std::cmp::Reverse(at.tree.files[*path].size));
        let parts = files.len().div_ceil(tool.batch);
        for n in 0..parts {
            let files: Vec<_> = files.iter().skip(n).step_by(parts).copied().collect();
            jobs.push(Job {
                tool,
                ready,
                marks: files.iter().map(|f| marks[f].clone()).collect(),
                files,
                of,
            });
        }
    }

    let mut unclean = vec![BTreeSet::new(); clean.len()];
    run(at, jobs, &mut answer, &mut clean, &mut unclean);
    // The mark of a set is that of each of its batches.
    for (clean, unclean) in clean.iter_mut().zip(&unclean) {
        clean.retain(|mark| !unclean.contains(mark));
    }
    for (start, clean) in starts.iter_mut().zip(clean) {
        start.clean = clean;
    }
    answer.findings.sort();
    // The same one from two batches: a file that two scripts source.
    answer.findings.dedup();
    answer.not_looked_at.sort();
    answer.looked.retain(|l| l.files > 0);
    answer
}

/// What a tool's clean answer for each file is kept by. What it is itself, and its arguments, are in
/// the store's key.
fn marks<'a>(tree: &Tree, tool: &Tool, files: &[&'a str]) -> BTreeMap<&'a str, String> {
    let settings = |path: &str| {
        let name = path.rsplit('/').next().unwrap_or(path);
        tool.config.iter().any(|c| c == name)
    };
    let all = (tree.files.iter().map(|(path, f)| (path, &f.sum))).chain(&tree.others);
    let settings = sum(all
        .filter(|(path, _)| settings(path))
        .flat_map(|(path, sum)| [path, sum]));
    let of = |path: &str| tree.files[path].sum.as_str();
    let set = sum(files.iter().flat_map(|path| [*path, of(path)]));
    let mark = |path: &str| match tool.scope {
        // By its path too: a name can say what a file is, and settings can be for a directory.
        Scope::File => sum(["file", &settings, path, of(path)]),
        Scope::Set => sum(["set", &settings, &set]),
    };
    files.iter().map(|path| (*path, mark(path))).collect()
}

/// The first declared are started first, and each is done before the next is taken.
fn run(
    at: &At,
    mut jobs: Vec<Job>,
    answer: &mut Answer,
    clean: &mut [BTreeSet<String>],
    unclean: &mut [BTreeSet<String>],
) {
    jobs.reverse();
    let (jobs, answered) = (Mutex::new(jobs), Mutex::new((answer, clean, unclean)));
    std::thread::scope(|scope| {
        for _ in 0..at.at_once.max(1) {
            scope.spawn(|| loop {
                let Some(job) = jobs.lock().expect("no job panics").pop() else {
                    return;
                };
                let (found, failed) = match Instant::now() >= at.until {
                    true => (vec![], Some("there was no time left for it".into())),
                    false => start(at, &job),
                };
                let mut answered = answered.lock().expect("no job panics");
                let (answer, clean, unclean) = &mut *answered;
                // With a finding nobody can say which file of the batch it goes by.
                match found.is_empty() && failed.is_none() {
                    true => clean[job.of].extend(job.marks),
                    false => unclean[job.of].extend(job.marks),
                }
                answer.findings.extend(found);
                if let Some(why) = failed {
                    let mut looked = answer.looked.iter_mut();
                    if let Some(l) = looked.find(|l| l.linter == job.tool.name) {
                        l.files -= job.files.len();
                    }
                    (answer.not_looked_at).push(not_looked(&job.tool.name, &job.files, why));
                }
            });
        }
    });
}

fn not_looked(linter: &str, files: &[&str], why: String) -> NotLooked {
    NotLooked {
        linter: linter.to_string(),
        files: files.iter().map(ToString::to_string).collect(),
        why,
    }
}

struct Output {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// What it printed goes to files, as one that it left behind could hold a pipe open for ever.
fn command(at: &At, job: &Job) -> Result<Output, String> {
    let name = &job.tool.name;
    let wrong = |e: std::io::Error| format!("{name}: {e}");
    let shut = |e: anyhow::Error| format!("{name} isn't started, as it can't be shut in: {e:#}");
    let mut out = tempfile::tempfile().map_err(wrong)?;
    let mut err = tempfile::tempfile().map_err(wrong)?;
    let mut command = Command::new("timeout");
    command
        .args(["-k", "5", &at.limit.as_secs().max(1).to_string()])
        .arg(&job.ready.program)
        .args(&job.tool.args)
        .arg("--")
        // No name is taken for an option so, by one that doesn't go by `--` either.
        .args(job.files.iter().map(|f| format!("./{f}")))
        .current_dir(&at.tree.top)
        .env_clear()
        .envs(at.env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null())
        .stdout(out.try_clone().map_err(wrong)?)
        .stderr(err.try_clone().map_err(wrong)?);
    // A thread of its own, as what is shut in stays so.
    let status = std::thread::scope(|scope| {
        let started = scope.spawn(|| {
            guard::shut_in(&job.ready.reads, &[&at.tree.top, &at.home]).map_err(shut)?;
            command.status().map_err(wrong)
        });
        (started.join()).unwrap_or_else(|_| Err(format!("{name}: its thread ended")))
    })?;
    let read = |file: &mut std::fs::File| -> Result<Vec<u8>, String> {
        let mut all = Vec::new();
        file.rewind().map_err(wrong)?;
        file.take(MOST + 1).read_to_end(&mut all).map_err(wrong)?;
        match all.len() as u64 > MOST {
            true => Err(format!("{name} said more than {MOST} bytes")),
            false => Ok(all),
        }
    };
    Ok(Output {
        status,
        stdout: read(&mut out)?,
        stderr: read(&mut err)?,
    })
}

fn said(ran: &Output) -> String {
    let all = [&ran.stdout[..], &ran.stderr[..]].concat();
    String::from_utf8_lossy(&all).trim().to_string()
}

/// What it found, and why it didn't look, if it didn't or not at all of it.
fn start(at: &At, job: &Job) -> (Vec<Finding>, Option<String>) {
    let tool = job.tool;
    let ran = match command(at, job) {
        Ok(ran) => ran,
        Err(why) => return (vec![], Some(why)),
    };
    let found = match tool.answers {
        Answers::Text if ran.status.code().is_some_and(|c| tool.found.contains(&c)) => {
            vec![Finding {
                file: None,
                line: None,
                linter: tool.name.clone(),
                rule: None,
                message: said(&ran),
            }]
        }
        Answers::Text => vec![],
        Answers::Pattern => pattern(tool, &ran),
        Answers::ShellcheckJson | Answers::GlintJson => {
            let read = match tool.answers {
                Answers::GlintJson => glint,
                _ => shellcheck,
            };
            match read(tool, &ran.stdout) {
                Ok(found) => found,
                Err(e) => {
                    return (
                        vec![],
                        Some(format!("its answer can't be read: {e}: {}", said(&ran))),
                    )
                }
            }
        }
    };
    let failed = match ran.status.code() {
        // Its exit says whether it is clean, as it does in CI: what it printed then are warnings.
        Some(0) => return (vec![], None),
        Some(code) if tool.found.contains(&code) && !found.is_empty() => None,
        Some(code) if tool.found.contains(&code) => Some(format!(
            "it failed with {code}, and no finding can be read: {}",
            said(&ran)
        )),
        Some(code) => Some(format!("it failed with {code}: {}", said(&ran))),
        None => Some(format!(
            "it was killed by signal {}",
            ran.status.signal().unwrap_or_default()
        )),
    };
    (found, failed)
}

fn pattern(tool: &Tool, ran: &Output) -> Vec<Finding> {
    let Some(pattern) = &tool.pattern else {
        return vec![];
    };
    (said(ran).lines())
        .filter_map(|line| pattern.captures(line))
        .map(|c| {
            let part = |name| c.name(name).map(|m| m.as_str().to_string());
            Finding {
                file: part("file").map(|f| f.trim_start_matches("./").to_string()),
                line: part("line").and_then(|l| l.parse().ok()),
                linter: tool.name.clone(),
                rule: part("rule"),
                message: part("message").unwrap_or_default(),
            }
        })
        .collect()
}

#[derive(serde::Deserialize)]
struct Shellcheck {
    comments: Vec<Comment>,
}

#[derive(serde::Deserialize)]
struct Comment {
    file: String,
    line: u32,
    level: String,
    code: u32,
    message: String,
}

fn shellcheck(tool: &Tool, out: &[u8]) -> Result<Vec<Finding>, serde_json::Error> {
    let all: Shellcheck = serde_json::from_slice(out)?;
    let finding = |c: Comment| Finding {
        file: Some(c.file.trim_start_matches("./").to_string()),
        line: Some(c.line),
        linter: tool.name.clone(),
        rule: Some(format!("SC{}", c.code)),
        message: format!("{}: {}", c.level, c.message),
    };
    Ok(all.comments.into_iter().map(finding).collect())
}

#[derive(serde::Deserialize)]
struct Glint {
    files: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
}

/// For each file its rules, each with the lines, or with true for one of the whole file.
fn glint(tool: &Tool, out: &[u8]) -> Result<Vec<Finding>, serde_json::Error> {
    // Clean, it may say nothing at all.
    if out.trim_ascii().is_empty() {
        return Ok(vec![]);
    }
    let all: Glint = serde_json::from_slice(out)?;
    let mut found = Vec::new();
    for (file, rules) in all.files {
        for (rule, at) in rules {
            let lines: Vec<Option<u32>> = match at.as_array() {
                Some(lines) => (lines.iter())
                    .map(|n| n.as_u64()?.try_into().ok())
                    .collect(),
                None => vec![None],
            };
            found.extend(lines.into_iter().map(|line| Finding {
                file: Some(file.trim_start_matches("./").to_string()),
                line,
                linter: tool.name.clone(),
                rule: Some(rule.clone()),
                message: rule.replace('_', " "),
            }));
        }
    }
    Ok(found)
}
