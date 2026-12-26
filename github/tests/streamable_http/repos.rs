use crate::support::*;
use botwork_mcp_github::pick::{CHECK_RUN, ISSUE};
use botwork_mcp_github::tools::repos::{
    ADVISORY_ALONE, ADVISORY_IN_A_LIST, ALERT_IN_A_LIST, BRANCH_IN_A_LIST, COMMIT_IN_A_LIST,
    FOUND_CODE, FOUND_REPOSITORY, FOUND_USER, RELEASE_IN_A_LIST, ROUTES, TAG_IN_A_LIST,
};
use botwork_mcp_github::GithubServer;
use serde_json::{json, Value};

#[tokio::test]
async fn every_tool_makes_calls_that_github_has() {
    let samples = [
        ("get_me", json!({})),
        (
            "search_code",
            json!({"query": "x", "per_page": 5, "page": 2, "sort": "s", "order": "asc"}),
        ),
        (
            "search_commits",
            json!({"query": "x", "per_page": 5, "page": 2, "sort": "s", "order": "asc"}),
        ),
        (
            "search_issues",
            json!({"query": "x", "per_page": 5, "page": 2, "sort": "s", "order": "asc"}),
        ),
        (
            "search_pull_requests",
            json!({"query": "x", "per_page": 5, "page": 2, "sort": "s", "order": "asc"}),
        ),
        (
            "search_repositories",
            json!({"query": "x", "per_page": 5, "page": 2, "sort": "s", "order": "asc"}),
        ),
        (
            "search_users",
            json!({"query": "x", "per_page": 5, "page": 2, "sort": "s", "order": "asc"}),
        ),
        ("list_branches", with(json!({"per_page": 5}))),
        ("list_tags", with(json!({"per_page": 5}))),
        ("list_commits", with(json!({"per_page": 5}))),
        ("list_releases", with(json!({"per_page": 5}))),
        (
            "get_commit",
            with(json!({"sha": "feature/x", "page": 2, "per_page": 5})),
        ),
        ("get_latest_release", with(json!({}))),
        ("get_release_by_tag", with(json!({"tag": "v1"}))),
        ("get_tag", with(json!({"tag": "a/v1"}))),
        ("get_branch", with(json!({"branch": "release/v1"}))),
        ("list_branch_rules", with(json!({"branch": "main"}))),
        (
            "compare_commits",
            with(json!({"base": "v1", "head": "u:feature/x", "per_page": 5})),
        ),
        ("get_tree", with(json!({"ref": "v1", "recursive": true}))),
        ("get_tree", with(json!({"ref": "v1"}))),
        (
            "list_check_runs",
            with(
                json!({"ref": "v1", "check_name": "c", "status": "completed", "filter": "all", "per_page": 5}),
            ),
        ),
        (
            "list_check_annotations",
            with(json!({"check_run_id": 5, "per_page": 5})),
        ),
        (
            "list_code_scanning_alerts",
            with(json!({"pull_number": 5, "state": "open", "tool_name": "CodeQL", "per_page": 5})),
        ),
        ("get_label", with(json!({"name": "area/build"}))),
        (
            "list_security_advisories",
            with(json!({"state": "draft", "sort": "updated", "direction": "asc", "per_page": 5})),
        ),
        (
            "get_security_advisory",
            with(json!({"ghsa_id": "GHSA-aaaa-bbbb-cccc"})),
        ),
    ];
    makes_only_calls_that_github_has(GithubServer::repos_router(), ROUTES, &samples).await;
}

#[tokio::test]
async fn pages_and_never_shows_the_token() {
    pages_and_keeps_the_token("list_branches", with(json!({})), "name").await;
}

/// GitHub's own example of an advisory, without most of its addresses.
fn advisory() -> Value {
    json!({
        "ghsa_id": "GHSA-abcd-1234-efgh",
        "cve_id": null,
        "url": "https://api.github.com/repos/o/r/security-advisories/GHSA-abcd-1234-efgh",
        "html_url": "https://github.com/o/r/security/advisories/GHSA-abcd-1234-efgh",
        "summary": "A short summary of the advisory.",
        "description": "A detailed description of what the advisory entails.",
        "severity": "critical",
        "author": {"login": "octocat", "id": 1, "avatar_url": "https://github.com/a.gif"},
        "publisher": null,
        "identifiers": [{"type": "GHSA", "value": "GHSA-abcd-1234-efgh"}],
        "state": "draft",
        "created_at": "2020-01-01T00:00:00Z",
        "updated_at": "2020-01-02T00:00:00Z",
        "published_at": null,
        "closed_at": null,
        "withdrawn_at": null,
        "submission": null,
        "vulnerabilities": [{
            "package": {"ecosystem": "pip", "name": "a-package"},
            "vulnerable_version_range": ">= 1.0.0, < 1.0.1",
            "patched_versions": "1.0.1",
            "vulnerable_functions": ["function1"],
        }],
        "cvss": {"vector_string": "CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H", "score": 9.8},
        "cvss_severities": {
            "cvss_v3": {"vector_string": "CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H", "score": 9.8},
            "cvss_v4": null,
        },
        "cwes": [{"cwe_id": "CWE-123", "name": "A CWE"}],
        "cwe_ids": ["CWE-123"],
        "credits": [{"login": "octocat", "type": "analyst"}],
        "credits_detailed": [{
            "user": {"login": "octocat", "id": 1, "avatar_url": "https://github.com/a.gif"},
            "type": "analyst",
            "state": "accepted",
        }],
        "collaborating_users": [{"login": "octokitten", "id": 2, "url": "https://api.github.com/users/octokitten"}],
        "collaborating_teams": [{"name": "Justice League", "slug": "justice-league"}],
        "private_fork": {"id": 217723378, "full_name": "o/r-ghsa-abcd-1234-efgh"},
    })
}

#[tokio::test]
async fn an_advisory_is_short_and_a_list_of_them_shorter() {
    let github = Github::with().await;
    let listed = json!({
        "ghsa_id": "GHSA-abcd-1234-efgh",
        "cve_id": null,
        "summary": "A short summary of the advisory.",
        "severity": "critical",
        "state": "draft",
        "created_at": "2020-01-01T00:00:00Z",
        "updated_at": "2020-01-02T00:00:00Z",
        "published_at": null,
    });

    github.answers(
        wiremock::ResponseTemplate::new(200)
            .insert_header(
                "link",
                "<https://api.github.com/repositories/1/security-advisories?per_page=1&after=Y3Vyc29y>; rel=\"next\"",
            )
            .set_body_json(json!([advisory()])),
    );
    let arguments = with(json!({"state": "draft", "per_page": 1}));
    let list = github.tool("list_security_advisories", arguments.clone());
    let list = list.await.expect("list");
    assert_eq!(
        list,
        json!({"data": [listed], "cursor": "per_page=1&after=Y3Vyc29y"})
    );
    let mut next = arguments;
    next["cursor"] = list["cursor"].clone();
    let list = github.tool("list_security_advisories", next);
    list.await.expect("next page");
    let asked: Vec<_> = github.asked().await.into_iter().map(|a| a.0).collect();
    assert_eq!(
        asked,
        [
            "GET /repos/o/r/security-advisories?per_page=1&state=draft",
            "GET /repos/o/r/security-advisories?per_page=1&after=Y3Vyc29y",
        ]
    );

    github.answers(wiremock::ResponseTemplate::new(200).set_body_json(advisory()));
    let arguments = with(json!({"ghsa_id": "GHSA-abcd-1234-efgh"}));
    let one = github.tool("get_security_advisory", arguments);
    let mut alone = listed;
    for (name, value) in [
        ("closed_at", json!(null)),
        ("withdrawn_at", json!(null)),
        ("description", advisory()["description"].clone()),
        ("vulnerabilities", advisory()["vulnerabilities"].clone()),
        ("cvss", advisory()["cvss"].clone()),
        ("cvss_severities", advisory()["cvss_severities"].clone()),
        ("cwes", advisory()["cwes"].clone()),
        ("credits", advisory()["credits"].clone()),
    ] {
        alone[name] = value;
    }
    assert_eq!(one.await.expect("one"), json!({"data": alone}));
    let asked = github.asked().await;
    assert_eq!(
        asked[0].0,
        "GET /repos/o/r/security-advisories/GHSA-abcd-1234-efgh"
    );

    // GitHub says 404 to a login that may not read them, and the tool says what GitHub said.
    github.answers(
        wiremock::ResponseTemplate::new(404).set_body_json(json!({"message": "Not Found"})),
    );
    let error = github.tool("list_security_advisories", with(json!({})));
    assert!(error.await.expect_err("404").contains("404"));
    github.stop().await;
}

#[tokio::test]
async fn the_tools_say_that_an_advisory_is_not_public() {
    let github = Github::with().await;
    let described = github.descriptions().await;
    for tool in ["list_security_advisories", "get_security_advisory"] {
        let said = &described[tool];
        assert!(said.contains("anywhere public"), "{tool}: {said}");
    }
    github.stop().await;
}

#[tokio::test]
async fn a_list_says_of_each_what_one_picks_from() {
    let find = || json!({"query": "x"});
    let items = Some("items");
    answers_are_short(&[
        ("search_code", find(), items, FOUND_CODE),
        ("search_commits", find(), items, COMMIT_IN_A_LIST),
        ("search_issues", find(), items, ISSUE),
        ("search_pull_requests", find(), items, ISSUE),
        ("search_repositories", find(), items, FOUND_REPOSITORY),
        ("search_users", find(), items, FOUND_USER),
        ("list_branches", with(json!({})), None, BRANCH_IN_A_LIST),
        ("list_tags", with(json!({})), None, TAG_IN_A_LIST),
        ("list_commits", with(json!({})), None, COMMIT_IN_A_LIST),
        ("list_releases", with(json!({})), None, RELEASE_IN_A_LIST),
        (
            "list_check_runs",
            with(json!({"ref": "v1"})),
            Some("check_runs"),
            CHECK_RUN,
        ),
        (
            "list_code_scanning_alerts",
            with(json!({})),
            None,
            ALERT_IN_A_LIST,
        ),
        (
            "list_security_advisories",
            with(json!({})),
            None,
            ADVISORY_IN_A_LIST,
        ),
        (
            "get_security_advisory",
            with(json!({"ghsa_id": "GHSA-aaaa-bbbb-cccc"})),
            None,
            ADVISORY_ALONE,
        ),
    ])
    .await;
}

/// Without them nobody can tell a token that lacks `repo` from a repository that isn't there.
#[tokio::test]
async fn says_what_the_token_may_do() {
    let github = Github::with().await;
    for (scopes, said) in [
        (Some("repo, workflow"), json!(["repo", "workflow"])),
        (Some(""), json!([])),
        (None, Value::Null),
    ] {
        let mut answer = wiremock::ResponseTemplate::new(200).set_body_json(json!({"login": "u"}));
        if let Some(scopes) = scopes {
            answer = answer.insert_header("x-oauth-scopes", scopes);
        }
        github.answers(answer);
        let me = github.tool("get_me", json!({})).await.expect("me");
        assert_eq!(me, json!({"data": {"login": "u", "token_scopes": said}}));
    }
    github.stop().await;
}
