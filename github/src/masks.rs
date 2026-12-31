//! Masks: what a caller of a shared server may read, and with which tools.
//!
//! GITHUB_MASKS names a YAML file with the masks by name, and the callers, each with the name of its
//! mask:
//!
//! ```yaml
//! masks:
//!   look:
//!     repos: ["envoyproxy/*", "botworkz/mcp"]
//!     tools: [list_issues, issue_read]  # left out: all of `TOOLS`
//! callers:
//!   alice: look
//!   bob: unmasked
//! default: look  # for every other caller; left out: they can do nothing
//! ```
//!
//! A mask can only take away. It has no tool that writes, and the client sends only requests that
//! read, for the repositories of the mask. `unmasked` is for a caller with all that a shared server
//! has. As a `default` it gives that to a misspelt name too.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Context;
use reqwest::Url;
use serde::Deserialize;

use crate::{error::GithubError, route::Call};

const FILE: &str = "GITHUB_MASKS";
const UNMASKED: &str = "unmasked";

/// The tools that a mask can have. They are listed by name, so a new tool is not included until it
/// is added here. Some tools that read are left out: searches and `get_me`, which are not limited to
/// one repository, and those that show security advisories or alerts. Check annotations are left
/// out too, as code scanning puts its alerts there.
pub const TOOLS: &[&str] = &[
    "compare_commits",
    "get_artifact_address",
    "get_branch",
    "get_cache_usage",
    "get_commit",
    "get_file_contents",
    "get_job_log",
    "get_label",
    "get_latest_release",
    "get_release_by_tag",
    "get_tag",
    "get_tree",
    "get_workflow_run",
    "issue_read",
    "list_branch_rules",
    "list_branches",
    "list_caches",
    "list_check_runs",
    "list_commits",
    "list_issues",
    "list_pending_deployments",
    "list_pull_requests",
    "list_releases",
    "list_review_threads",
    "list_run_artifacts",
    "list_tags",
    "list_workflow_jobs",
    "list_workflow_runs",
    "pull_request_read",
];

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Masks {
    masks: BTreeMap<String, Mask>,
    callers: BTreeMap<String, String>,
    /// The mask of every caller who isn't in `callers`.
    default: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Mask {
    repos: Vec<String>,
    #[serde(default = "every_tool")]
    tools: BTreeSet<String>,
}

fn every_tool() -> BTreeSet<String> {
    TOOLS.iter().map(ToString::to_string).collect()
}

/// YAML in which a name that is there twice is a mistake, and nothing is guessed.
fn read(text: &str) -> anyhow::Result<Masks> {
    let how = serde_saphyr::options! {
        no_schema: true,
        duplicate_keys: serde_saphyr::DuplicateKeyPolicy::Error,
        with_snippet: false,
    };
    Ok(serde_saphyr::from_str_with_options(text, how)?)
}

impl Masks {
    /// None without the file: every caller then has what the server has.
    pub(crate) fn from_vars(
        shared: bool,
        var: impl Fn(&str) -> Option<String>,
    ) -> anyhow::Result<Option<Self>> {
        let Some(path) = var(FILE) else {
            return Ok(None);
        };
        anyhow::ensure!(
            shared,
            "{FILE} needs GITHUB_SHARED: without it callers have no names"
        );
        let text = std::fs::read_to_string(&path).with_context(|| format!("{FILE}={path}"))?;
        let all: Self = read(&text).with_context(|| format!("{FILE}={path}"))?;
        all.check().with_context(|| format!("{FILE}={path}"))?;
        Ok(Some(all))
    }

    fn check(&self) -> anyhow::Result<()> {
        for (name, mask) in &self.masks {
            anyhow::ensure!(name != UNMASKED, "a mask can't be named {UNMASKED:?}");
            mask.check().with_context(|| format!("the mask {name:?}"))?;
        }
        let default = self.default.iter().map(|mask| ("default", mask));
        let callers = self.callers.iter().map(|(name, mask)| (&**name, mask));
        for (who, mask) in callers.chain(default) {
            anyhow::ensure!(
                mask == UNMASKED || self.masks.contains_key(mask),
                "{who} has the mask {mask:?}, which there isn't"
            );
        }
        Ok(())
    }

    /// The caller's mask, or None for one who is unmasked.
    pub(crate) fn of(&self, caller: &str) -> Result<Option<&Mask>, GithubError> {
        let name = self.callers.get(caller).or(self.default.as_ref());
        let name = name.ok_or(GithubError::Refused(
            "this caller is not in the server's list",
        ))?;
        Ok(self.masks.get(name))
    }
}

impl Mask {
    fn check(&self) -> anyhow::Result<()> {
        anyhow::ensure!(!self.repos.is_empty(), "it has no repos");
        anyhow::ensure!(!self.tools.is_empty(), "it has no tools");
        for name in &self.repos {
            let plain = |part: &str| {
                let known = |b: u8| b.is_ascii_alphanumeric() || b"-_.".contains(&b);
                !part.is_empty() && part.bytes().all(known)
            };
            let parts = name.split_once('/');
            anyhow::ensure!(
                parts.is_some_and(|(o, r)| plain(o) && (r == "*" || plain(r))),
                "{name:?} is neither owner/name nor owner/*"
            );
        }
        for name in &self.tools {
            anyhow::ensure!(
                TOOLS.contains(&name.as_str()),
                "{name:?} is not one of the tools that a mask can have"
            );
        }
        Ok(())
    }

    pub(crate) fn has_tool(&self, name: &str) -> bool {
        self.tools.contains(name)
    }

    /// Whether this repository is in the list, by its name or by its owner.
    fn has_repo(&self, name: &str) -> bool {
        // A `/` in a repository's name would be encoded in the path. No real name has one.
        let Some((owner, repo)) = name.split_once('/').filter(|(_, r)| !r.contains('/')) else {
            return false;
        };
        self.repos
            .iter()
            .any(|listed| match listed.split_once('/') {
                Some((theirs, any)) => {
                    theirs.eq_ignore_ascii_case(owner)
                        && (any == "*" || any.eq_ignore_ascii_case(repo))
                }
                None => false,
            })
    }

    /// Checks each request to GitHub, whichever tool makes it.
    pub(crate) fn allows(&self, call: &Call, url: &Url) -> Result<(), &'static str> {
        if !call.reads() {
            return Err("this caller can only read");
        }
        if !call.repo().is_some_and(|name| self.has_repo(&name)) {
            return Err("this caller can't read that repository");
        }
        // An issue can have sub-issues from other repositories.
        if call.route.path.ends_with("/sub_issues") {
            return Err("sub-issues can be from any repository");
        }
        // `USER:BRANCH` names a commit in a fork, which may be a repository that is not listed. Of
        // the other values, only a label can have a colon. This checks the query of the final URL,
        // because a page's cursor replaces the whole query.
        let label = call.route.path.ends_with("/labels/{}");
        let of_a_fork = url
            .query_pairs()
            .any(|(name, value)| matches!(&*name, "ref" | "sha") && value.contains(':'));
        if !label && call.has_colon() || of_a_fork {
            return Err("commits of another fork can't be read here");
        }
        Ok(())
    }
}
