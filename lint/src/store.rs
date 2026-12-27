//! What the server keeps, by key: what it fetched, and what it answered.

use anyhow::Context;
use std::cell::Cell;
use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// An answer or marks this old are let go.
const KEPT: Duration = Duration::from_secs(30 * 86400);
/// So often they are looked for.
const FORGETS: Duration = Duration::from_secs(86400);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Bytes, by their own sha256. Whoever gets them checks it.
    Content,
    /// An answer, by the sum of all that it goes by. It can be made again.
    Answer,
    /// The marks of a linter's clean files in a commit. They can be made again.
    Marks,
}

impl Kind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Content => "content",
            Self::Answer => "answers",
            Self::Marks => "marks",
        }
    }
}

/// A key is hex digits.
///
/// The server goes on without its store: what isn't got is made again.
pub trait Store: Send {
    fn get(&self, kind: Kind, key: &str) -> anyhow::Result<Option<Vec<u8>>>;
    fn put(&self, kind: Kind, key: &str, value: &[u8]) -> anyhow::Result<()>;
}

/// A directory on this machine.
pub struct Directory {
    top: PathBuf,
    forgot: Cell<Instant>,
}

impl Directory {
    pub fn new(top: PathBuf) -> anyhow::Result<Self> {
        let new = Self {
            top,
            forgot: Cell::new(Instant::now()),
        };
        for kind in [Kind::Content, Kind::Answer, Kind::Marks] {
            let dir = new.dir(kind);
            std::fs::create_dir_all(&dir).with_context(|| dir.display().to_string())?;
        }
        new.forget();
        Ok(new)
    }

    fn dir(&self, kind: Kind) -> PathBuf {
        self.top.join(kind.name())
    }

    fn forget(&self) {
        self.forgot.set(Instant::now());
        let all = [Kind::Answer, Kind::Marks].map(|kind| std::fs::read_dir(self.dir(kind)));
        for entry in all.into_iter().flatten().flatten().flatten() {
            let at = entry.metadata().and_then(|m| m.modified()).ok();
            if at
                .and_then(|at| at.elapsed().ok())
                .is_some_and(|e| e > KEPT)
            {
                _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

impl Store for Directory {
    fn get(&self, kind: Kind, key: &str) -> anyhow::Result<Option<Vec<u8>>> {
        match std::fs::read(self.dir(kind).join(key)) {
            Ok(value) => Ok(Some(value)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("the store's {key}")),
        }
    }

    /// Whole or not at all.
    fn put(&self, kind: Kind, key: &str, value: &[u8]) -> anyhow::Result<()> {
        let dir = self.dir(kind);
        let write = || -> std::io::Result<()> {
            let mut part = tempfile::NamedTempFile::new_in(&dir)?;
            part.write_all(value)?;
            part.persist(dir.join(key))?;
            Ok(())
        };
        write().with_context(|| format!("the store can't keep {key}"))?;
        if self.forgot.get().elapsed() > FORGETS {
            self.forget();
        }
        Ok(())
    }
}
