//! Which files, by their paths alone.

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use serde::de::Error;
use serde::Deserialize;

/// One without a `/` is about the name, in any directory; one with a `/` is about the whole path.
/// `*` stays in its directory and `**` doesn't.
#[derive(Clone, Default)]
pub struct Globs {
    said: Vec<String>,
    all: GlobSet,
    /// Those that name some files and not just any.
    some: GlobSet,
}

impl std::fmt::Debug for Globs {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        self.said.fmt(f)
    }
}

impl<'a> Deserialize<'a> for Globs {
    fn deserialize<D: serde::Deserializer<'a>>(from: D) -> Result<Self, D::Error> {
        let said = Vec::<String>::deserialize(from)?;
        let (mut all, mut some) = (GlobSetBuilder::new(), GlobSetBuilder::new());
        for one in &said {
            if one.is_empty() || one.starts_with(['/', '!']) || one.ends_with('/') {
                let why = "a glob is of files' paths in the repository, as src/** or *.sh";
                return Err(D::Error::custom(format!("{one:?}: {why}")));
            }
            if one.split('/').any(|part| part == "." || part == "..") {
                return Err(D::Error::custom(format!(
                    "{one:?}: no path has a . or .. in it"
                )));
            }
            let whole = match one.contains('/') {
                true => one.clone(),
                false => format!("**/{one}"),
            };
            let glob = (GlobBuilder::new(&whole)
                .literal_separator(true)
                .empty_alternates(true)
                .build())
            .map_err(D::Error::custom)?;
            if one.chars().any(|c| !"*/".contains(c)) {
                some.add(glob.clone());
            }
            all.add(glob);
        }
        Ok(Self {
            said,
            all: all.build().map_err(D::Error::custom)?,
            some: some.build().map_err(D::Error::custom)?,
        })
    }
}

impl Globs {
    pub fn is_empty(&self) -> bool {
        self.said.is_empty()
    }

    pub fn has(&self, path: &str) -> bool {
        self.all.is_match(path)
    }

    /// Whether it is meant by more than a glob for every file.
    pub fn means(&self, path: &str) -> bool {
        self.some.is_match(path)
    }
}
