//! What to run over a commit: a repository's `lint.yaml`, or a profile of the server's.

use anyhow::ensure;
use serde::de::IgnoredAny;
use serde::Deserialize;

use crate::globs::Globs;
use crate::yaml;

/// The file that has a repository's rules, in its top directory.
pub const FILE: &str = "lint.yaml";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    pub linters: Vec<Linter>,
}

/// One of the server's tools, over the files that it is for.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Linter {
    /// The tool's, with a variant of it in brackets: `name[variant]`.
    pub name: String,
    /// The tool's, as the server has it. Without this it is the server's choice.
    pub version: Option<String>,
    /// More files than the tool's own.
    #[serde(default)]
    pub include: Globs,
    /// And none of these.
    #[serde(default)]
    pub exclude: Globs,
    /// Whether it gives arguments, which are the server's alone to give: that is refused in words of
    /// its own, as a repository could think that they count.
    #[serde(default, deserialize_with = "given")]
    pub args: bool,
}

fn given<'a, D: serde::Deserializer<'a>>(from: D) -> Result<bool, D::Error> {
    IgnoredAny::deserialize(from).map(|_| true)
}

impl Rules {
    pub fn read(text: &str) -> anyhow::Result<Self> {
        let rules: Self = yaml::read(text)?;
        rules.check()?;
        Ok(rules)
    }

    pub fn check(&self) -> anyhow::Result<()> {
        ensure!(!self.linters.is_empty(), "there is no linter");
        let mut names = std::collections::HashSet::new();
        for linter in &self.linters {
            let name = &linter.name;
            ensure!(names.insert(name), "{name}: declared twice");
            ensure!(
                !linter.args,
                "{name}: this server takes no arguments from a repository; a tool's are in the \
                 server's config, with its variants"
            );
        }
        Ok(())
    }
}
