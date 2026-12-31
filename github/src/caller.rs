//! For a server that several callers share with one login, each known by a name that the proxy
//! before it sets. It is on when GITHUB_SHARED is `true`. Then a call without a name is refused,
//! the log says who changed what, and nobody can merge, approve a pull request, or change files and
//! branches.

use std::future::Future;

use rmcp::model::Extensions;

use crate::{
    error::GithubError,
    route::{Call, Route},
};

/// The proxy sets it, and takes out any that came with the call.
pub const CALLER_HEADER: &str = "x-caller";

tokio::task_local! {
    static CALLER: Caller;
}

/// Who called, and which tool.
#[derive(Debug, Clone)]
struct Caller {
    /// Or why there is none.
    name: Result<String, &'static str>,
    tool: String,
}

const NO_NAME: &str = "the call has no caller's name";

pub(crate) fn name_in(request: &Extensions) -> Result<String, &'static str> {
    let parts = request.get::<http::request::Parts>().ok_or(NO_NAME)?;
    let mut all = parts.headers.get_all(CALLER_HEADER).iter();
    let name = all.next().filter(|name| !name.is_empty()).ok_or(NO_NAME)?;
    if all.next().is_some() {
        return Err("the call has more than one caller's name");
    }
    let plain = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-';
    match name.to_str() {
        Ok(name) if name.as_bytes().iter().all(plain) => Ok(name.to_string()),
        _ => Err("a caller's name, in x-caller, can have only a-z, 0-9 and -"),
    }
}

/// Runs a tool in the name of who called it, which each request has to say anew.
pub async fn called<F: Future>(request: &Extensions, tool: &str, run: F) -> F::Output {
    let caller = Caller {
        name: name_in(request),
        tool: tool.to_string(),
    };
    CALLER.scope(caller, run).await
}

/// Who called, on a shared server.
pub(crate) fn name() -> Result<String, GithubError> {
    let name = CALLER.try_with(|c| c.name.clone());
    name.unwrap_or(Err(NO_NAME)).map_err(GithubError::Refused)
}

pub(crate) fn shared(var: impl Fn(&str) -> Option<String>) -> anyhow::Result<bool> {
    match var("GITHUB_SHARED").as_deref() {
        None | Some("" | "false") => Ok(false),
        Some("true") => Ok(true),
        _ => anyhow::bail!("GITHUB_SHARED is neither true nor false"),
    }
}

/// What a shared server changes. All else is refused, also what a server gets later on: a test
/// wants each of them here or in OFF.
const ON: &[(&str, &str)] = &[
    ("PATCH", "/repos/{}/{}/pulls/comments/{}"),
    ("POST", "/repos/{}/{}/pulls/{}/requested_reviewers"),
    ("DELETE", "/repos/{}/{}/pulls/{}/requested_reviewers"),
    ("PATCH", "/repos/{}/{}/issues/comments/{}"),
    ("POST", "/repos/{}/{}/issues/{}/labels"),
    ("DELETE", "/repos/{}/{}/issues/{}/labels/{}"),
    ("POST", "/repos/{}/{}/issues/{}/assignees"),
    ("DELETE", "/repos/{}/{}/issues/{}/assignees"),
    ("POST", "/repos/{}/{}/actions/workflows/{}/dispatches"),
    ("POST", "/repos/{}/{}/actions/runs/{}/cancel"),
    ("POST", "/repos/{}/{}/actions/runs/{}/approve"),
    ("POST", "/repos/{}/{}/actions/runs/{}/pending_deployments"),
    ("POST", "/graphql"),
    ("POST", "/repos/{}/{}/actions/jobs/{}/rerun"),
    ("POST", "/repos/{}/{}/actions/runs/{}/rerun"),
    ("POST", "/repos/{}/{}/actions/runs/{}/rerun-failed-jobs"),
    ("POST", "/repos/{}/{}/issues"),
    ("PATCH", "/repos/{}/{}/issues/{}"),
    ("POST", "/repos/{}/{}/issues/{}/comments"),
    ("POST", "/repos/{}/{}/issues/{}/sub_issues"),
    ("POST", "/repos/{}/{}/pulls"),
    ("PATCH", "/repos/{}/{}/pulls/{}"),
    ("POST", "/repos/{}/{}/pulls/{}/comments/{}/replies"),
    ("POST", "/repos/{}/{}/pulls/{}/reviews"),
    ("DELETE", "/repos/{}/{}/pulls/{}/reviews/{}"),
    ("POST", "/repos/{}/{}/pulls/{}/reviews/{}/events"),
];
/// Merging is the owner's, and files and branches are git's.
const OFF: &[(&str, &str)] = &[
    ("DELETE", "/repos/{}/{}/contents/{*}"),
    ("PUT", "/repos/{}/{}/contents/{*}"),
    ("POST", "/repos/{}/{}/git/commits"),
    ("POST", "/repos/{}/{}/git/refs"),
    ("PATCH", "/repos/{}/{}/git/refs/heads/{*}"),
    ("POST", "/repos/{}/{}/git/trees"),
    ("PUT", "/repos/{}/{}/pulls/{}/merge"),
    ("PUT", "/repos/{}/{}/pulls/{}/update-branch"),
];

/// Whether it is settled if a shared server makes this call.
pub fn settled(route: &Route) -> bool {
    let route = (route.method, route.path);
    route.0 == "GET" || ON.contains(&route) != OFF.contains(&route)
}

/// Whether a shared server makes this call.
pub(crate) fn check(call: &Call) -> Result<(), GithubError> {
    let name = CALLER.try_with(|c| c.name.as_ref().err().copied());
    let why = if let Some(wrong) = name.unwrap_or(Some(NO_NAME)) {
        wrong
    } else if call.reads() {
        return Ok(());
    } else if !ON.contains(&(call.route.method, call.route.path)) {
        "this is off here for everybody: merging, and what changes files or branches"
    } else {
        // Without an event a review is pending, and is asked about again when it is sent off.
        match call.body.as_ref().and_then(|b| b.get("event")) {
            None => return Ok(()),
            Some(event) if matches!(event.as_str(), Some("COMMENT" | "REQUEST_CHANGES")) => {
                return Ok(())
            }
            Some(_) => "a review can only be COMMENT or REQUEST_CHANGES here",
        }
    };
    tracing::warn!("[mcp-github] refused {}: {why}", said(call));
    Err(GithubError::Refused(why))
}

/// A call for the log: who, by which tool, where, the numbers in it, and what the tool notes.
/// Nothing of what is written.
pub(crate) fn said(call: &Call) -> String {
    let caller = CALLER.try_with(Clone::clone).ok();
    let (name, tool) = match &caller {
        Some(c) => (c.name.as_deref().unwrap_or("nobody"), c.tool.as_str()),
        None => ("nobody", "no tool"),
    };
    let repo = call.repo().unwrap_or_else(|| "no repository".into());
    let numbers: String = call.numbers().map(|n| format!(" {n}")).collect();
    let route = call.route;
    format!(
        "{name} {tool} {repo:?}{numbers}{} ({} {})",
        call.note, route.method, route.path
    )
}
