//! The server's own file: the tools it has, its profiles, and the repositories it lints.

use anyhow::{ensure, Context};
use regex::Regex;
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};
use std::path::{Component, Path, PathBuf};

use crate::globs::Globs;
use crate::rules::{Linter, Rules};
use crate::yaml;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub tools: Vec<Tool>,
    #[serde(default)]
    pub profiles: Vec<Profile>,
    #[serde(default)]
    pub repos: Vec<Repo>,
    /// Where tools and answers are kept. Without it, in a directory of LINT_DATA.
    pub store: Option<S3>,
}

/// A bucket. Its login isn't in here.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct S3 {
    pub url: String,
    pub region: String,
    pub bucket: String,
}

/// A program that rules can name. It is in the image, at `program`, or fetched from `url`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tool {
    pub name: String,
    pub version: String,
    pub program: Option<PathBuf>,
    pub url: Option<String>,
    pub sha256: Option<String>,
    /// Where it is in the tar that `url` gives. Without this, `url` gives the program itself.
    pub path: Option<PathBuf>,
    /// After these come a `--` and the files.
    #[serde(default)]
    pub args: Vec<String>,
    /// What rules can ask for instead, as `name[variant]`.
    #[serde(default)]
    pub variants: BTreeMap<String, Variant>,
    /// The files that it is for.
    pub files: Globs,
    #[serde(default)]
    pub scope: Scope,
    /// The names of the files that it takes settings from, in whatever directory.
    #[serde(default)]
    pub config: Vec<String>,
    /// What it has to read beside its checkout, itself and the system's libraries: paths from `/`.
    #[serde(default)]
    pub reads: Vec<PathBuf>,
    /// How to read what it prints.
    #[serde(default)]
    pub answers: Answers,
    /// For `answers: pattern`: a line's `file`, `line`, `rule` and `message`, by those names.
    #[serde(default, deserialize_with = "regex")]
    pub pattern: Option<Regex>,
    /// The exits that mean it looked, and found something. Any other but 0 is a failure of its own.
    #[serde(default = "one")]
    pub found: Vec<i32>,
    /// How many files at once.
    #[serde(default = "batch")]
    pub batch: usize,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Answers {
    /// If it finds something, all it printed is one finding.
    #[default]
    Text,
    /// A finding for each line that matches `pattern`.
    Pattern,
    /// shellcheck's `-f json1`.
    ShellcheckJson,
    /// glint's.
    GlintJson,
}

fn one() -> Vec<i32> {
    vec![1]
}

fn batch() -> usize {
    64
}

fn regex<'a, D: serde::Deserializer<'a>>(from: D) -> Result<Option<Regex>, D::Error> {
    let said = String::deserialize(from)?;
    Regex::new(&said)
        .map(Some)
        .map_err(serde::de::Error::custom)
}

/// Another way to start a tool.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Variant {
    /// All of them, in place of the tool's.
    pub args: Vec<String>,
    /// The tool's, without this.
    pub scope: Option<Scope>,
}

/// What a tool's clean answer is kept by, beside the tool, its arguments and its settings. It is
/// started in the whole checkout either way.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Scope {
    /// For each file its path and its content.
    #[default]
    File,
    /// All the files that it takes, together.
    Set,
}

/// Rules of the server's.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub name: String,
    pub linters: Vec<Linter>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Repo {
    pub name: String,
    pub url: String,
    pub accept: Accept,
    pub profile: Option<String>,
}

/// What the server takes from a repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Accept {
    /// Nothing: the profile is the rules.
    None,
    /// Its `lint.yaml`. The profile is for a commit without one.
    Repo,
}

fn plain(name: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    !name.starts_with(['.', '-']) && !name.is_empty() && name.chars().all(word)
}

impl Config {
    pub fn load(at: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(at).with_context(|| at.display().to_string())?;
        Self::read(&text).with_context(|| at.display().to_string())
    }

    pub fn read(text: &str) -> anyhow::Result<Self> {
        let config: Self = yaml::read(text)?;
        config.check()?;
        Ok(config)
    }

    fn check(&self) -> anyhow::Result<()> {
        let mut seen = HashSet::new();
        for tool in &self.tools {
            let (name, version) = (&tool.name, &tool.version);
            ensure!(plain(name), "{name:?} can't be a tool's name");
            ensure!(!version.is_empty(), "{name}: no version");
            ensure!(seen.insert((name, version)), "{name} {version}: twice");
            (tool.check()).with_context(|| format!("{name} {version}"))?;
        }
        let mut seen = HashSet::new();
        for profile in &self.profiles {
            let name = &profile.name;
            ensure!(seen.insert(name), "profile {name}: twice");
            (self.check_profile(profile)).with_context(|| format!("profile {name}"))?;
        }
        let mut seen = HashSet::new();
        for repo in &self.repos {
            let name = &repo.name;
            ensure!(plain(name), "{name:?} can't be a repository's name");
            ensure!(seen.insert(name), "repository {name}: twice");
            let url = &repo.url;
            ensure!(!url.is_empty() && !url.starts_with('-'), "{name}: no URL");
            ensure!(
                repo.accept == Accept::Repo || repo.profile.is_some(),
                "{name}: with accept: none it needs a profile"
            );
            if let Some(profile) = &repo.profile {
                ensure!(
                    self.profile(profile).is_some(),
                    "{name}: there is no profile {profile}"
                );
            }
        }
        Ok(())
    }

    fn check_profile(&self, profile: &Profile) -> anyhow::Result<()> {
        let rules = Rules {
            linters: profile.linters.clone(),
        };
        rules.check()?;
        for linter in &rules.linters {
            (self.tool(linter)).map_err(|what| anyhow::anyhow!("tools has no {what}"))?;
        }
        Ok(())
    }

    /// The tool that a linter asks for, or what there isn't. Without a version it is the first of
    /// that name.
    pub fn tool(&self, linter: &Linter) -> Result<Tool, String> {
        let version = linter.version.as_ref();
        let (name, variant) = match linter.name.strip_suffix(']').map(|n| n.split_once('[')) {
            Some(Some((name, variant))) => (name, Some(variant)),
            _ => (linter.name.as_str(), None),
        };
        let is = |t: &&Tool| t.name == name && version.is_none_or(|v| t.version == *v);
        let tool = (self.tools.iter()).find(is).ok_or_else(|| match version {
            Some(version) => format!("{name} {version}"),
            None => name.to_string(),
        })?;
        tool.variant(variant)
    }

    pub fn profile(&self, name: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.name == name)
    }
}

impl Tool {
    /// As it is started for one that asks for this variant, or for none.
    fn variant(&self, name: Option<&str>) -> Result<Self, String> {
        let mut tool = self.clone();
        let mut variants = std::mem::take(&mut tool.variants);
        let Some(name) = name else {
            return Ok(tool);
        };
        let variant = (variants.remove(name))
            .ok_or_else(|| format!("variant {name:?} of {} {}", self.name, self.version))?;
        tool.name = format!("{}[{name}]", self.name);
        tool.args = variant.args;
        tool.scope = variant.scope.unwrap_or(self.scope);
        Ok(tool)
    }

    fn check(&self) -> anyhow::Result<()> {
        ensure!(!self.files.is_empty(), "files has no glob");
        ensure!(self.batch > 0, "batch is at least 1");
        let named = |c: &String| !c.is_empty() && !c.contains('/');
        ensure!(
            self.config.iter().all(named),
            "config has files' names, in whatever directory, and no path"
        );
        ensure!(
            self.reads.iter().all(|path| path.is_absolute()),
            "reads has paths from /"
        );
        for name in self.variants.keys() {
            ensure!(plain(name), "{name:?} can't be a variant's name");
        }
        let message = |p: &Regex| p.capture_names().any(|n| n == Some("message"));
        ensure!(
            (self.answers == Answers::Pattern) == self.pattern.is_some()
                && self.pattern.as_ref().is_none_or(message),
            "answers: pattern goes with a pattern, which names at least a message"
        );
        let Some(url) = &self.url else {
            let program = self.program.as_ref();
            let program = program.context("it needs a url, or the program that is in the image")?;
            ensure!(program.is_absolute(), "program is a path from /");
            ensure!(
                self.sha256.is_none() && self.path.is_none(),
                "sha256 and path go with a url"
            );
            return Ok(());
        };
        ensure!(
            self.program.is_none(),
            "it is in the image or at a url, not both"
        );
        ensure!(
            url.starts_with("https://") || url.starts_with("http://"),
            "{url} is no address"
        );
        let digit = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        ensure!(
            (self.sha256.as_ref()).is_some_and(|s| s.len() == 64 && s.bytes().all(digit)),
            "a url needs its sha256, 64 digits in lower case"
        );
        if let Some(path) = &self.path {
            let inside = |c| matches!(c, Component::Normal(_));
            ensure!(
                path.components().next().is_some() && path.components().all(inside),
                "path is one in the tar"
            );
        }
        Ok(())
    }
}
