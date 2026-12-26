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

/// A web page can have its own name lead to this machine: such a name isn't answered.
#[tokio::test]
async fn it_answers_to_this_machines_names_and_those_it_is_given() {
    let github = Github::with().await;
    for (header, value, status) in [
        ("host", "localhost:8000", 200),
        ("host", "[::1]", 200),
        ("host", "github.example", 200),
        ("host", "github.example:8000", 200),
        ("host", "other.example:8000", 200),
        ("host", "other.example", 403),
        ("host", "page.example", 403),
        ("origin", "https://app.example", 200),
        ("origin", "https://page.example", 403),
    ] {
        let got = github.status_with(header, value).await;
        assert_eq!(got, status, "{header}: {value}");
    }
    github.stop().await;

    for (name, value) in [
        ("MCP_ALLOWED_HOSTS", "*"),
        ("MCP_ALLOWED_HOSTS", "ok.example, https://github.example"),
        ("MCP_ALLOWED_ORIGINS", "app.example"),
    ] {
        let error = server(&[(name, value)]).expect_err(value);
        assert!(error.to_string().contains(name), "{error}");
    }
}
