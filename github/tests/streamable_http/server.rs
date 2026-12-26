use std::collections::BTreeSet;

use botwork_mcp_github::GithubServer;

use crate::support::*;

#[tokio::test]
async fn one_server_has_the_tools_of_every_part() {
    let parts = [
        GithubServer::repos_router(),
        GithubServer::issues_router(),
        GithubServer::pulls_router(),
        GithubServer::contents_router(),
        GithubServer::actions_router(),
    ];
    let named: Vec<_> = parts.iter().flat_map(names).collect();
    let once: BTreeSet<_> = named.iter().cloned().collect();
    assert_eq!(named.len(), once.len(), "a name twice: {named:?}");

    let github = Github::with().await;
    let served: BTreeSet<_> = github.descriptions().await.into_keys().collect();
    assert_eq!(served, once);
    github.stop().await;
}

/// Alone it reads what is public without a login. Callers who share it share its login.
#[test]
fn only_a_shared_server_needs_a_login() {
    server(&[]).expect("a server without a login");
    let error = server(&[("GITHUB_SHARED", "true")]).expect_err("no login");
    assert!(error.to_string().contains("GITHUB_TOKEN"), "{error}");
    server(&[("GITHUB_SHARED", "yes")]).expect_err("neither true nor false");
}
