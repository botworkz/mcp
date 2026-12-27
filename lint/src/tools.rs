//! The server's tools: those in the image, and those it fetches, each once.

use anyhow::{ensure, Context};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use tracing::warn;

use crate::config::Tool;
use crate::store::{Kind, Store};

/// So much is fetched for one tool, and no more.
const MOST: u64 = 256 << 20;
/// So long it may take.
const FETCH: Duration = Duration::from_secs(300);
/// Debian's list of what is installed, each with its version.
const PACKAGES: &str = "/var/lib/dpkg/status";

/// One sum for all the parts, each apart from the next.
pub fn sum(parts: impl IntoIterator<Item = impl AsRef<[u8]>>) -> String {
    let mut all = Sha256::new();
    for part in parts {
        let part = part.as_ref();
        all.update((part.len() as u64).to_be_bytes());
        all.update(part);
    }
    hex(&all.finalize())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A tool that can be started.
#[derive(Debug, Clone)]
pub struct Ready {
    pub program: PathBuf,
    /// What it reads of its own: all that came with it, and what its entry names.
    pub reads: Vec<PathBuf>,
    /// What an answer of it goes by.
    pub sum: String,
}

impl Ready {
    /// By all that is declared of it too, and by what it can load: its program may be a few lines
    /// that start the rest.
    fn new(tool: &Tool, program: PathBuf, its: &Path, sum_of_it: &str) -> Self {
        let mut loads = vec![];
        for path in tool.reads.iter().map(PathBuf::as_path) {
            contents(path, &mut loads);
        }
        contents(Path::new(PACKAGES), &mut loads);
        let sum = sum([sum_of_it, &format!("{tool:?}"), &sum(loads)]);
        let mut reads = tool.reads.clone();
        reads.push(its.into());
        Self {
            program,
            reads,
            sum,
        }
    }
}

/// Every file there, with its path. What can't be read a tool can't either.
fn contents(path: &Path, all: &mut Vec<Vec<u8>>) {
    if let Ok(entries) = std::fs::read_dir(path) {
        let mut paths: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
        paths.sort();
        for path in paths
            .iter()
            .filter(|path| !(path.is_symlink() && path.is_dir()))
        {
            contents(path, all);
        }
    } else if path.is_file() {
        all.push(path.as_os_str().as_bytes().to_vec());
        all.push(std::fs::read(path).unwrap_or_default());
    }
}

/// `scratch` is this process's own: the tools as they are started, out of the store.
pub fn ready(tool: &Tool, store: &dyn Store, scratch: &Path) -> anyhow::Result<Ready> {
    let (Some(url), Some(sha256)) = (&tool.url, &tool.sha256) else {
        let program = tool.program.clone().context("it has no program")?;
        let file = std::fs::read(&program).with_context(|| program.display().to_string())?;
        let sum = sum([tool.version.as_bytes(), &file]);
        return Ok(Ready::new(tool, program.clone(), &program, &sum));
    };
    let within = (tool.path.clone()).unwrap_or_else(|| "program".into());
    // By its place in it too, as one tar can have two tools.
    let sum = sum([&tool.version, sha256, &*within.to_string_lossy()]);
    let dir = scratch.join(&sum);
    let program = dir.join(&within);
    if !dir.exists() {
        let bytes = match store.get(Kind::Content, sha256) {
            Ok(Some(bytes)) if is(&bytes) == *sha256 => bytes,
            kept => {
                if let Err(e) = kept {
                    warn!("no tool from the store: {e:#}");
                }
                let bytes = fetch(url, sha256)?;
                if let Err(e) = store.put(Kind::Content, sha256, &bytes) {
                    warn!("a tool isn't kept: {e:#}");
                }
                bytes
            }
        };
        let part = tempfile::tempdir_in(scratch)?;
        let whole = part.path().join("whole");
        std::fs::create_dir(&whole)?;
        match tool.path {
            Some(_) => {
                let tar = part.path().join("tar");
                std::fs::write(&tar, &bytes)?;
                unpack(&tar, &whole)?;
            }
            None => std::fs::write(whole.join(&within), &bytes)?,
        }
        let program = whole.join(&within);
        let meta = std::fs::metadata(&program)
            .with_context(|| format!("{url} has no {}", within.display()))?;
        ensure!(meta.is_file(), "{url}: {} is no file", within.display());
        let mode = meta.permissions().mode() | 0o555;
        std::fs::set_permissions(&program, PermissionsExt::from_mode(mode))?;
        std::fs::rename(&whole, &dir)?;
    }
    Ok(Ready::new(tool, program, &dir, &sum))
}

fn is(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// Only what has this sha256.
fn fetch(url: &str, sha256: &str) -> anyhow::Result<Vec<u8>> {
    let client = reqwest::blocking::Client::builder()
        .timeout(FETCH)
        .build()?;
    let answer = client.get(url).send()?.error_for_status()?;
    let mut bytes = Vec::new();
    answer.take(MOST + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MOST,
        "{url} gives more than {MOST} bytes"
    );
    let is = is(&bytes);
    ensure!(is == sha256, "{url} has the sha256 {is}, not {sha256}");
    Ok(bytes)
}

fn unpack(tar: &Path, to: &Path) -> anyhow::Result<()> {
    let ran = Command::new("tar")
        .args(["--no-same-owner", "--no-same-permissions", "-xf"])
        .arg(tar)
        .arg("-C")
        .arg(to)
        .output()
        .context("tar")?;
    let why = String::from_utf8_lossy(&ran.stderr);
    ensure!(ran.status.success(), "tar: {}", why.trim());
    Ok(())
}
