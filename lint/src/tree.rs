//! What is in a commit's checkout.

use anyhow::{ensure, Context};
use std::collections::BTreeMap;
use std::fs::FileType;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::tools::sum;

#[derive(PartialEq)]
pub struct File {
    /// Of its content, and whether it is a program.
    pub sum: String,
    pub size: usize,
    /// It has a NUL in it, so many a linter doesn't read it, or not all of it.
    pub nul: bool,
}

pub struct Tree {
    pub top: PathBuf,
    /// The regular files. A link, or another repository's directory, is given to no linter.
    pub files: BTreeMap<String, File>,
    /// Those, each with the sum of where it leads and of the file of the checkout that is there.
    pub others: BTreeMap<String, String>,
    paths: Vec<u8>,
    /// All that is there, git's own file and the directories too.
    all: BTreeMap<PathBuf, FileType>,
    git: Vec<u8>,
}

/// Each path under `top`, and what it is. It follows no link.
fn walk(
    top: &Path,
    mut each: impl FnMut(PathBuf, FileType) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut dirs = vec![top.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            each(entry.path(), kind)?;
            if kind.is_dir() {
                dirs.push(entry.path());
            }
        }
    }
    Ok(())
}

impl Tree {
    /// `paths` is git's list of the files, with a NUL after each.
    pub fn read(top: &Path, paths: &[u8]) -> anyhow::Result<Self> {
        let whole = top.canonicalize()?;
        let (mut files, mut others) = (BTreeMap::new(), BTreeMap::new());
        for path in paths.split(|b| *b == 0).filter(|p| !p.is_empty()) {
            let path = std::str::from_utf8(path).context("a path that isn't UTF-8")?;
            let at = top.join(path);
            let meta = std::fs::symlink_metadata(&at).with_context(|| path.to_string())?;
            if !meta.is_file() {
                let to = std::fs::read_link(&at).unwrap_or_default();
                let there = (at.canonicalize())
                    .ok()
                    .filter(|to| to.is_file() && to.starts_with(&whole));
                let there = there.map(std::fs::read).transpose()?.unwrap_or_default();
                others.insert(
                    path.to_string(),
                    sum([to.as_os_str().as_bytes(), &there[..]]),
                );
                continue;
            }
            let data = std::fs::read(&at).with_context(|| path.to_string())?;
            files.insert(
                path.to_string(),
                File {
                    sum: sum([
                        &[u8::from(meta.permissions().mode() & 0o111 != 0)],
                        &data[..],
                    ]),
                    size: data.len(),
                    nul: data.contains(&0),
                },
            );
        }
        let mut all = BTreeMap::new();
        walk(top, |path, kind| {
            all.insert(path, kind);
            Ok(())
        })?;
        Ok(Self {
            top: top.into(),
            files,
            others,
            paths: paths.into(),
            all,
            git: std::fs::read(top.join(".git"))?,
        })
    }

    /// Nothing in it was written, made or taken away since. **After a tool has run no git may be
    /// started in it:** a tool can have put a `.git` of its own there, whose config names a program
    /// to start, or whose list hides a file.
    pub fn is_as_it_was(&self) -> bool {
        self.unchanged().is_ok()
    }

    fn unchanged(&self) -> anyhow::Result<()> {
        let mut seen = 0;
        // First, so that what is read then is still where it was.
        walk(&self.top, |path, kind| {
            ensure!(self.all.get(&path) == Some(&kind), "{}", path.display());
            seen += 1;
            Ok(())
        })?;
        ensure!(seen == self.all.len(), "something is gone");
        let git = self.top.join(".git");
        let size = std::fs::symlink_metadata(&git)?.len();
        ensure!(size == self.git.len() as u64, "git's file");
        ensure!(std::fs::read(&git)? == self.git, "git's file");
        let now = Self::read(&self.top, &self.paths)?;
        ensure!(
            now.files == self.files && now.others == self.others,
            "a file's content"
        );
        Ok(())
    }
}
