use crate::support::*;
use botwork_mcp_github::pick::{CHECK_RUN, COMMENT};
use botwork_mcp_github::tools::pulls::{
    FILE, PULL_IN_A_LIST, REVIEW_COMMENT, REVIEW_IN_A_LIST, ROUTES,
};
use botwork_mcp_github::GithubServer;
use serde_json::{json, Value};

#[tokio::test]
async fn every_tool_makes_calls_that_github_has() {
    let samples = [
        (
            "list_pull_requests",
            with(json!({"per_page": 5, "state": "open", "base": "main", "head": "o:b"})),
        ),
        (
            "pull_request_read",
            with(json!({"method": "get", "pull_number": 5, "page": 2, "per_page": 5})),
        ),
        (
            "pull_request_read",
            with(json!({"method": "get_diff", "pull_number": 5, "page": 2, "per_page": 5})),
        ),
        (
            "pull_request_read",
            with(json!({"method": "get_status", "pull_number": 5, "page": 2, "per_page": 5})),
        ),
        (
            "pull_request_read",
            with(json!({"method": "get_files", "pull_number": 5, "page": 2, "per_page": 5})),
        ),
        (
            "pull_request_read",
            with(
                json!({"method": "get_review_comments", "pull_number": 5, "page": 2, "per_page": 5}),
            ),
        ),
        (
            "pull_request_read",
            with(json!({"method": "get_reviews", "pull_number": 5, "page": 2, "per_page": 5})),
        ),
        (
            "pull_request_read",
            with(json!({"method": "get_comments", "pull_number": 5, "page": 2, "per_page": 5})),
        ),
        (
            "pull_request_read",
            with(json!({"method": "get_check_runs", "pull_number": 5, "page": 2, "per_page": 5})),
        ),
        (
            "create_pull_request",
            with(json!({"title": "t", "head": "b", "base": "main", "body": "b", "draft": true})),
        ),
        (
            "update_pull_request",
            with(
                json!({"pull_number": 5, "title": "t", "body": "b", "state": "closed", "base": "main"}),
            ),
        ),
        (
            "update_pull_request_branch",
            with(json!({"pull_number": 5, "expected_head_sha": "s"})),
        ),
        (
            "merge_pull_request",
            with(
                json!({"pull_number": 5, "commit_title": "t", "commit_message": "m", "merge_method": "squash", "sha": "s"}),
            ),
        ),
        (
            "pull_request_review_write",
            with(
                json!({"method": "create", "pull_number": 5, "event": "COMMENT", "body": "b", "commit_id": "s"}),
            ),
        ),
        (
            "pull_request_review_write",
            with(
                json!({"method": "submit_pending", "pull_number": 5, "review_id": 7, "event": "APPROVE"}),
            ),
        ),
        (
            "pull_request_review_write",
            with(json!({"method": "delete_pending", "pull_number": 5, "review_id": 7})),
        ),
        (
            "add_comment_to_pending_review",
            with(json!({"pull_number": 5, "review_id": 7, "path": "a", "line": 3, "body": "b"})),
        ),
        (
            "add_reply_to_pull_request_comment",
            with(json!({"pull_number": 5, "comment_id": 8, "body": "b"})),
        ),
        (
            "list_review_threads",
            with(json!({"pull_number": 5, "per_page": 5, "cursor": "C"})),
        ),
        (
            "resolve_review_thread",
            with(json!({"pull_number": 5, "thread_id": "T", "resolved": true})),
        ),
        (
            "resolve_review_thread",
            with(json!({"pull_number": 5, "thread_id": "T", "resolved": false})),
        ),
        ("set_draft", with(json!({"pull_number": 5, "draft": true}))),
        ("set_draft", with(json!({"pull_number": 5, "draft": false}))),
        (
            "update_review_comment",
            with(json!({"comment_id": 8, "body": "b"})),
        ),
        (
            "reviewers_write",
            with(
                json!({"pull_number": 5, "method": "add", "reviewers": ["a"], "team_reviewers": ["t"]}),
            ),
        ),
        (
            "reviewers_write",
            with(json!({"pull_number": 5, "method": "remove", "reviewers": ["a"]})),
        ),
    ];
    makes_only_calls_that_github_has(GithubServer::pulls_router(), ROUTES, &samples).await;
}

#[tokio::test]
async fn pages_and_never_shows_the_token() {
    pages_and_keeps_the_token("list_pull_requests", with(json!({})), "title").await;
}

#[tokio::test]
async fn a_diff_is_a_diff() {
    let github = Github::with().await;
    github.answers(wiremock::ResponseTemplate::new(200).set_body_string("diff --git a/x b/x\n"));
    let read = with(json!({"method": "get_diff", "pull_number": 5}));
    let diff = github.tool("pull_request_read", read).await.expect("diff");
    assert_eq!(diff["data"], "diff --git a/x b/x\n");
    assert_eq!(github.accepted().await, "application/vnd.github.diff");
    github.stop().await;
}

#[tokio::test]
async fn checks_are_those_of_the_head() {
    let github = Github::with().await;
    for (method, last) in [("get_status", "status"), ("get_check_runs", "check-runs")] {
        let read = with(json!({"method": method, "pull_number": 5}));
        let answer = github.tool("pull_request_read", read).await.expect(method);
        // Of all that the stand-in says, a status has only the commit.
        if method == "get_status" {
            assert_eq!(answer, json!({"data": {"sha": "made"}}));
        }
        let asked: Vec<_> = github.asked().await.into_iter().map(|a| a.0).collect();
        assert_eq!(
            asked,
            [
                "GET /repos/o/r/pulls/5".to_string(),
                format!("GET /repos/o/r/commits/head/{last}"),
            ]
        );
    }
    github.stop().await;
}

#[tokio::test]
async fn a_review_has_comments_on_lines() {
    let github = Github::with().await;
    let review = with(json!({"method": "create", "pull_number": 5,
        "comments": [{"path": "a", "body": "b", "line": 3}]}));
    github
        .tool("pull_request_review_write", review)
        .await
        .expect("review");
    assert_eq!(
        github.asked().await[0].1,
        json!({"comments": [{"path": "a", "body": "b", "line": 3}]})
    );

    let comment = json!({"pull_number": 5, "review_id": 7, "path": "a", "body": "b"});
    github
        .tool("add_comment_to_pending_review", with(comment))
        .await
        .expect("comment");
    let asked = github.asked().await;
    assert_eq!(asked[0].0, "GET /repos/o/r/pulls/5/reviews/7");
    assert_eq!(
        asked[1].1["variables"]["input"],
        json!({"pullRequestReviewId": "NODE", "path": "a", "body": "b", "subjectType": "FILE"})
    );
    github.stop().await;
}

#[tokio::test]
async fn a_comment_that_github_did_not_make_is_an_error() {
    let github = Github::with().await;
    let comment =
        with(json!({"pull_number": 5, "review_id": 7, "path": "a", "line": 999, "body": "b"}));
    let nothing = json!({"addPullRequestReviewThread": {"thread": null}});
    for (answer, want) in [
        (json!({"node_id": "NODE", "data": nothing}), "no comment"),
        (json!({"data": nothing}), "no node_id"),
    ] {
        github.answers(wiremock::ResponseTemplate::new(200).set_body_json(answer));
        let error = github
            .tool("add_comment_to_pending_review", comment.clone())
            .await
            .expect_err(want);
        assert!(error.contains(want), "{error}");
    }
    github.stop().await;
}

#[tokio::test]
async fn nobody_merges_or_approves_on_a_shared_server() {
    let review = |method, event| {
        let arguments = json!({"pull_number": 5, "method": method, "review_id": 6, "event": event, "body": "b"});
        ("pull_request_review_write", with(arguments))
    };
    let on = [
        (
            "create_pull_request",
            with(json!({"title": "t", "head": "b", "base": "main"})),
        ),
        review("create", json!("COMMENT")),
        review("create", json!("REQUEST_CHANGES")),
        review("create", Value::Null),
        review("submit_pending", json!("COMMENT")),
        review("delete_pending", Value::Null),
        (
            "add_comment_to_pending_review",
            with(json!({"pull_number": 5, "review_id": 6, "path": "a", "body": "b"})),
        ),
    ];
    let off = [
        ("merge_pull_request", with(json!({"pull_number": 5}))),
        (
            "update_pull_request_branch",
            with(json!({"pull_number": 5})),
        ),
        review("create", json!("APPROVE")),
        review("create", json!("approve")),
        review("submit_pending", json!("APPROVE")),
    ];
    shares(ROUTES, &on, &off).await;
}

#[tokio::test]
async fn a_thread_is_resolved_only_where_it_is() {
    let github = Github::with().await;
    let of = json!({"pull_number": 5});
    let threads = github.tool("list_review_threads", with(of)).await;
    let want = json!({"data": [{"id": "THREAD"}], "cursor": "NEXT"});
    assert_eq!(threads, Ok(want));

    let resolve = |more: Value| {
        let mut all = with(json!({"pull_number": 5, "thread_id": "T", "resolved": true}));
        for (name, value) in more.as_object().expect("object") {
            all[name] = value.clone();
        }
        all
    };
    github.asked().await;
    for elsewhere in [json!({"pull_number": 6}), json!({"repo": "other"})] {
        let error = github
            .tool("resolve_review_thread", resolve(elsewhere))
            .await;
        assert!(error.expect_err("elsewhere").contains("isn't in this"));
    }
    let asked = github.asked().await;
    let query = |a: &(String, Value)| a.1["query"].as_str().map(|q| q.starts_with("query"));
    assert!(asked.iter().all(|a| query(a) == Some(true)), "{asked:?}");

    let done = github
        .tool("resolve_review_thread", resolve(json!({})))
        .await;
    assert_eq!(done, Ok(json!({"data": {"thread": {"id": "THREAD"}}})));
    let asked = github.asked().await;
    let mutation = asked[1].1["query"].as_str().expect("query");
    assert!(mutation.contains("done: resolveReviewThread"), "{mutation}");
    github.stop().await;
}

#[tokio::test]
async fn a_list_says_of_each_what_one_picks_from() {
    let read = |method: &str| with(json!({"method": method, "pull_number": 5}));
    answers_are_short(&[
        ("list_pull_requests", with(json!({})), None, PULL_IN_A_LIST),
        ("pull_request_read", read("get_files"), None, FILE),
        (
            "pull_request_read",
            read("get_review_comments"),
            None,
            REVIEW_COMMENT,
        ),
        (
            "pull_request_read",
            read("get_reviews"),
            None,
            REVIEW_IN_A_LIST,
        ),
        ("pull_request_read", read("get_comments"), None, COMMENT),
        (
            "pull_request_read",
            read("get_check_runs"),
            Some("check_runs"),
            CHECK_RUN,
        ),
    ])
    .await;
}

/// As GitHub answers for a pull request, much shortened: each of its two repositories alone
/// has some 6 KB.
#[tokio::test]
async fn a_pull_request_in_a_list_is_short_and_alone_it_is_whole() {
    let github = Github::with().await;
    let user = json!({"login": "u", "id": 1, "url": "https://api.github.com/users/u"});
    let repo = json!({
        "id": 1,
        "full_name": "o/r",
        "owner": user,
        "forks_url": "https://api.github.com/repos/o/r/forks",
        "default_branch": "main",
    });
    let pull = json!({
        "url": "https://api.github.com/repos/o/r/pulls/5",
        "id": 1,
        "html_url": "https://github.com/o/r/pull/5",
        "diff_url": "https://github.com/o/r/pull/5.diff",
        "number": 5,
        "state": "open",
        "locked": false,
        "title": "Fix it",
        "user": user,
        "body": "A long text.",
        "created_at": "2026-01-01T00:00:00Z",
        "updated_at": "2026-01-02T00:00:00Z",
        "closed_at": null,
        "merged_at": null,
        "merge_commit_sha": "c0ffee",
        "assignees": [],
        "requested_reviewers": [user],
        "requested_teams": [],
        "labels": [{"id": 2, "name": "ci", "color": "ededed"}],
        "milestone": {"number": 1, "title": "v1", "url": "https://api.github.com/repos/o/r/milestones/1"},
        "draft": true,
        "head": {"label": "u:fix", "ref": "fix", "sha": "abc", "user": user, "repo": repo},
        "base": {"label": "o:main", "ref": "main", "sha": "def", "user": user, "repo": repo},
        "_links": {"self": {"href": "https://api.github.com/repos/o/r/pulls/5"}},
        "author_association": "MEMBER",
        "auto_merge": {"enabled_by": user, "merge_method": "squash", "commit_title": "Fix it"},
    });
    let short = json!({
        "number": 5,
        "title": "Fix it",
        "state": "open",
        "draft": true,
        "user": {"login": "u"},
        "labels": [{"name": "ci"}],
        "assignees": [],
        "requested_reviewers": [{"login": "u"}],
        "milestone": {"title": "v1"},
        "head": {"label": "u:fix", "ref": "fix", "sha": "abc"},
        "base": {"ref": "main"},
        "auto_merge": {"merge_method": "squash"},
        "created_at": "2026-01-01T00:00:00Z",
        "updated_at": "2026-01-02T00:00:00Z",
        "closed_at": null,
        "merged_at": null,
    });

    github.answers(wiremock::ResponseTemplate::new(200).set_body_json(json!([pull])));
    let list = github.tool("list_pull_requests", with(json!({}))).await;
    assert_eq!(list.expect("list"), json!({"data": [short]}));

    github.answers(wiremock::ResponseTemplate::new(200).set_body_json(pull.clone()));
    let read = with(json!({"method": "get", "pull_number": 5}));
    let one = github.tool("pull_request_read", read).await;
    assert_eq!(one.expect("one"), json!({"data": pull}));
    github.stop().await;
}
