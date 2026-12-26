use crate::support::*;
use botwork_mcp_github::pick::{COMMENT, ISSUE};
use botwork_mcp_github::tools::issues::{LABEL_IN_A_LIST, ROUTES};
use botwork_mcp_github::GithubServer;
use serde_json::json;

#[tokio::test]
async fn every_tool_makes_calls_that_github_has() {
    let samples = [
        (
            "list_issues",
            with(
                json!({"per_page": 5, "state": "open", "labels": ["a", "b"], "since": "2026-01-01T00:00:00Z"}),
            ),
        ),
        (
            "issue_read",
            with(json!({"method": "get", "issue_number": 5, "page": 2})),
        ),
        (
            "issue_read",
            with(json!({"method": "get_comments", "issue_number": 5, "page": 2, "per_page": 5})),
        ),
        (
            "issue_read",
            with(json!({"method": "get_sub_issues", "issue_number": 5, "page": 2, "per_page": 5})),
        ),
        (
            "issue_read",
            with(json!({"method": "get_labels", "issue_number": 5, "page": 2, "per_page": 5})),
        ),
        (
            "issue_write",
            with(json!({"method": "create", "title": "t"})),
        ),
        (
            "issue_write",
            with(
                json!({"method": "update", "issue_number": 5, "title": "t", "body": "b", "state": "closed"}),
            ),
        ),
        (
            "add_issue_comment",
            with(json!({"issue_number": 5, "body": "b"})),
        ),
        (
            "update_issue_comment",
            with(json!({"comment_id": 8, "body": "b"})),
        ),
        (
            "label_write",
            with(json!({"issue_number": 5, "method": "add", "label": "l"})),
        ),
        (
            "label_write",
            with(json!({"issue_number": 5, "method": "remove", "label": "area/x"})),
        ),
        (
            "assignees_write",
            with(json!({"issue_number": 5, "method": "add", "assignees": ["a"]})),
        ),
        (
            "assignees_write",
            with(json!({"issue_number": 5, "method": "remove", "assignees": ["a"]})),
        ),
        (
            "sub_issue_write",
            with(json!({"issue_number": 5, "sub_issue_id": 9})),
        ),
    ];
    makes_only_calls_that_github_has(GithubServer::issues_router(), ROUTES, &samples).await;
}

#[tokio::test]
async fn pages_and_never_shows_the_token() {
    pages_and_keeps_the_token("list_issues", with(json!({})), "title").await;
}

#[tokio::test]
async fn closing_an_issue_leaves_its_text() {
    let github = Github::with().await;
    let close = with(json!({"method": "update", "issue_number": 5, "state": "closed"}));
    github.tool("issue_write", close).await.expect("closed");
    let (request, body) = github.asked().await.remove(0);
    assert_eq!(request, "PATCH /repos/o/r/issues/5");
    assert_eq!(body, json!({"state": "closed"}));
    github.stop().await;
}

#[tokio::test]
async fn a_shared_server_asks_for_a_name() {
    let on = [(
        "add_issue_comment",
        with(json!({"issue_number": 5, "body": "b"})),
    )];
    shares(ROUTES, &on, &[]).await;
}

#[tokio::test]
async fn a_list_says_of_each_what_one_picks_from() {
    let read = |method: &str| with(json!({"method": method, "issue_number": 5}));
    answers_are_short(&[
        ("list_issues", with(json!({})), None, ISSUE),
        ("issue_read", read("get_comments"), None, COMMENT),
        ("issue_read", read("get_sub_issues"), None, ISSUE),
        ("issue_read", read("get_labels"), None, LABEL_IN_A_LIST),
    ])
    .await;
}

/// As GitHub answers for an issue, much shortened: what a list leaves out is most of it.
#[tokio::test]
async fn an_issue_in_a_list_is_short_and_alone_it_is_whole() {
    let github = Github::with().await;
    let user = |login: &str| {
        json!({
            "login": login,
            "id": 1,
            "node_id": "MDQ6VXNlcjE=",
            "avatar_url": "https://avatars.githubusercontent.com/u/1?v=4",
            "followers_url": format!("https://api.github.com/users/{login}/followers"),
            "site_admin": false,
        })
    };
    let issue = json!({
        "url": "https://api.github.com/repos/o/r/issues/5",
        "repository_url": "https://api.github.com/repos/o/r",
        "labels_url": "https://api.github.com/repos/o/r/issues/5/labels{/name}",
        "html_url": "https://github.com/o/r/issues/5",
        "id": 1,
        "node_id": "I_kwDO",
        "number": 5,
        "title": "It fails",
        "user": user("u"),
        "labels": [{"id": 2, "url": "https://api.github.com/repos/o/r/labels/bug", "name": "bug", "color": "d73a4a"}],
        "state": "open",
        "locked": false,
        "assignees": [user("a")],
        "milestone": null,
        "comments": 3,
        "created_at": "2026-01-01T00:00:00Z",
        "updated_at": "2026-01-02T00:00:00Z",
        "closed_at": null,
        "author_association": "MEMBER",
        "body": "A long text.",
        "reactions": {"url": "https://api.github.com/repos/o/r/issues/5/reactions", "total_count": 0},
        "state_reason": null,
    });
    let short = json!({
        "number": 5,
        "title": "It fails",
        "state": "open",
        "state_reason": null,
        "user": {"login": "u"},
        "labels": [{"name": "bug"}],
        "assignees": [{"login": "a"}],
        "milestone": null,
        "comments": 3,
        "created_at": "2026-01-01T00:00:00Z",
        "updated_at": "2026-01-02T00:00:00Z",
        "closed_at": null,
        "html_url": "https://github.com/o/r/issues/5",
    });

    github.answers(wiremock::ResponseTemplate::new(200).set_body_json(json!([issue])));
    let list = github.tool("list_issues", with(json!({}))).await;
    assert_eq!(list.expect("list"), json!({"data": [short]}));

    github.answers(wiremock::ResponseTemplate::new(200).set_body_json(issue.clone()));
    let read = with(json!({"method": "get", "issue_number": 5}));
    let one = github.tool("issue_read", read).await;
    assert_eq!(one.expect("one"), json!({"data": issue}));
    github.stop().await;
}
