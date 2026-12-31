//! What a caller with a mask can do. `support::only_reads` also runs every tool's samples for some.

use std::collections::BTreeSet;

use botwork_mcp_github::masks::TOOLS;
use serde_json::json;
use wiremock::ResponseTemplate;

use crate::support::*;

const MASKS: &str = r#"
masks:
  all:
    repos: [o/r]
  owner:
    repos: ["O/*"]
  few:
    repos: [o/r]
    tools: [list_tags, issue_read]
callers:
  alice: all
  bob: few
  carol: owner
"#;

/// The names are repeated here on purpose, so that a new tool has to be added in both places.
#[tokio::test]
async fn a_mask_has_only_tools_that_read() {
    let mut github = Github::masked(MASKS).await;
    github.called_by(&["alice"]);
    let listed = github.said("tools/list", json!({})).await;
    let tools = listed["result"]["tools"].as_array().expect("tools");
    for tool in tools {
        let hint = &tool["annotations"]["readOnlyHint"];
        assert_eq!(*hint, json!(true), "{tool}");
        let name = tool["name"].as_str().expect("name");
        for word in [
            "write", "create", "update", "delete", "merge", "push", "alert", "advisor", "search",
        ] {
            assert!(!name.contains(word), "{name}");
        }
    }
    let names: BTreeSet<_> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    let wanted = "compare_commits get_artifact_address get_branch get_cache_usage get_commit \
        get_file_contents get_job_log get_label get_latest_release get_release_by_tag get_tag \
        get_tree get_workflow_run issue_read list_branch_rules list_branches list_caches \
        list_check_runs list_commits list_issues list_pending_deployments list_pull_requests \
        list_releases list_review_threads list_run_artifacts list_tags list_workflow_jobs \
        list_workflow_runs pull_request_read";
    assert_eq!(names, wanted.split_whitespace().collect());
    assert_eq!(tools.len(), names.len());
    github.stop().await;
}

/// Each request is by its own caller, on one server.
#[tokio::test]
async fn a_caller_has_the_tools_of_its_mask_and_no_others() {
    let mut github = Github::masked(MASKS).await;
    let call = |name: &str| json!({"name": name, "arguments": with(json!({}))});

    github.called_by(&["bob"]);
    let names: Vec<_> = github.descriptions().await.into_keys().collect();
    assert_eq!(names, ["issue_read", "list_tags"]);
    let tags = github.tool("list_tags", with(json!({}))).await;
    tags.expect("its tool");
    github.asked().await;
    for name in ["list_branches", "issue_write", "no_such_tool"] {
        let said = github.said("tools/call", call(name)).await;
        assert_eq!(said["error"]["message"], json!("tool not found"), "{name}");
    }

    // Not in the file, or without a name: nothing, and no list either.
    for names in [&["bobby"][..], &["all"], &[], &["alice", "bob"]] {
        github.called_by(names);
        for said in [
            github.said("tools/list", json!({})).await,
            github.said("tools/call", call("list_tags")).await,
        ] {
            let error = said["error"]["message"].as_str().expect("an error");
            assert!(error.starts_with("refused: "), "{names:?}: {error}");
        }
    }
    assert_eq!(github.asked().await, []);

    github.called_by(&["alice"]);
    let said = github.said("tools/call", call("list_branches")).await;
    assert!(said["error"].is_null(), "{said}");
    github.stop().await;
}

/// Only for a caller who isn't named, and never for a call without one name.
#[tokio::test]
async fn a_default_is_for_who_is_not_in_the_file() {
    let masks = "{masks: {a: {repos: [o/r], tools: [list_tags]}, b: {repos: [o/r]}}, \
        callers: {alice: a, bob: unmasked}, default: DEFAULT}";
    for (default, others, all) in [
        ("a", 1, false),
        ("b", TOOLS.len(), false),
        ("unmasked", 0, true),
    ] {
        let mut github = Github::masked(&masks.replace("DEFAULT", default)).await;
        github.called_by(&["bob"]);
        let every = github.descriptions().await;
        github.called_by(&["alice"]);
        let names: Vec<_> = github.descriptions().await.into_keys().collect();
        assert_eq!(names, ["list_tags"], "{default}");
        for other in ["carol", "alic", "default"] {
            github.called_by(&[other]);
            let has = github.descriptions().await;
            let wanted = if all { every.len() } else { others };
            assert_eq!(has.len(), wanted, "{default}: {other}");
        }
        for names in [&[][..], &[""], &["alice", "carol"], &["Carol"]] {
            github.called_by(names);
            let said = github.said("tools/list", json!({})).await;
            let error = said["error"]["message"].as_str().expect("an error");
            assert!(error.starts_with("refused: "), "{names:?}: {error}");
        }
        github.stop().await;
    }
}

/// `unmasked` is what every caller has on a server without masks.
#[tokio::test]
async fn an_unmasked_caller_has_every_tool() {
    let masks = "{masks: {a: {repos: [o/r]}}, callers: {alice: a, bob: unmasked}}";
    let mut masked = Github::masked(masks).await;
    let mut plain = Github::shared("true").await;
    masked.called_by(&["bob"]);
    plain.called_by(&["bob"]);
    assert_eq!(masked.descriptions().await, plain.descriptions().await);
    let comment = with(json!({"issue_number": 5, "body": "b"}));
    let bobs = masked.tool("add_issue_comment", comment.clone()).await;
    bobs.expect("as on any shared server");
    masked.asked().await;

    masked.called_by(&["alice"]);
    let call = json!({"name": "add_issue_comment", "arguments": comment});
    let said = masked.said("tools/call", call).await;
    assert_eq!(said["error"]["message"], json!("tool not found"));
    assert_eq!(masked.asked().await, []);
    masked.stop().await;
    plain.stop().await;
}

/// No mistake in the settings may give more than was meant.
#[test]
fn it_does_not_start_with_a_mistake_in_its_masks() {
    server(&Masks::with(MASKS).vars()).expect("masks");
    for (masks, why) in [
        ("", "unexpected end of input"),
        ("{masks: {a: {repos: [o/r]}}}", "missing field `callers`"),
        (
            "{masks: {a: {repo: [o/r]}}, callers: {b: a}}",
            "unknown field",
        ),
        (
            "{masks: {a: {tools: [list_tags]}}, callers: {b: a}}",
            "missing field `repos`",
        ),
        ("{masks: {a: {repos: []}}, callers: {b: a}}", "no repos"),
        (
            "{masks: {a: {repos: [o/r], tools: []}}, callers: {b: a}}",
            "no tools",
        ),
        (
            "{masks: {a: {repos: [o/r], tools: [issue_write]}}, callers: {b: a}}",
            "issue_write",
        ),
        (
            "{masks: {a: {repos: [o/r], tools: [search_code]}}, callers: {b: a}}",
            "search_code",
        ),
        (
            "{masks: {a: {repos: [o/r], tool: [list_tags]}}, callers: {b: a}}",
            "unknown field",
        ),
        (
            "{masks: {a: {repos: [o/r]}}, callers: {b: a}, more: {}}",
            "unknown field",
        ),
        (
            "{masks: {a: {repos: ['*/r']}}, callers: {b: a}}",
            "neither owner/name",
        ),
        (
            "{masks: {a: {repos: ['o/r*']}}, callers: {b: a}}",
            "neither owner/name",
        ),
        (
            "{masks: {a: {repos: ['*']}}, callers: {b: a}}",
            "neither owner/name",
        ),
        (
            "{masks: {a: {repos: ['o']}}, callers: {b: a}}",
            "neither owner/name",
        ),
        (
            "{masks: {a: {repos: ['o/r/s']}}, callers: {b: a}}",
            "neither owner/name",
        ),
        (
            "{masks: {a: {repos: [o/r]}}, callers: {b: c}}",
            "which there isn't",
        ),
        (
            "{masks: {a: {repos: [o/r]}}, callers: {b: a}, default: c}",
            "default has the mask \"c\", which there isn't",
        ),
        (
            "{masks: {a: {repos: [o/r]}}, callers: {b: a}, default: a, default: unmasked}",
            "duplicate",
        ),
        (
            "{masks: {unmasked: {repos: [o/r]}}, callers: {b: unmasked}}",
            "can't be named",
        ),
        (
            "{masks: {a: {repos: [o/r]}}, callers: {b: a, b: unmasked}}",
            "duplicate",
        ),
        (
            "{masks: {a: {repos: [o/r]}}, callers: {b: a}}\n---\n{}",
            "document",
        ),
        (
            "{masks: {a: {repos: [o/r], tools: }}, callers: {b: a}}",
            "expected sequence",
        ),
    ] {
        let file = Masks::with(masks);
        let error = format!("{:#}", server(&file.vars()).expect_err(masks));
        assert!(error.contains(why), "{masks}: {error}");
    }
}

#[test]
fn it_does_not_start_without_the_file_that_is_named() {
    let masks = Masks::with(MASKS);
    let [shared, token, file] = masks.vars();
    let gone = format!("{}-gone", masks.path());
    for (vars, why) in [
        (&[token, file][..], "needs GITHUB_SHARED"),
        (&[shared, token, ("GITHUB_MASKS", &gone)], "No such file"),
        (&[shared, token, ("GITHUB_MASKS", "")], "No such file"),
    ] {
        let error = format!("{:#}", server(vars).expect_err(why));
        assert!(error.contains(why), "{why}: {error}");
    }
}

/// GitHub also finds the commits of a fork through the repository that was forked.
#[tokio::test]
async fn a_mask_stays_in_the_repository_that_is_named() {
    let mut github = Github::masked(MASKS).await;
    for caller in ["alice", "carol"] {
        github.called_by(&[caller]);
        for (tool, more) in [
            (
                "compare_commits",
                json!({"base": "main", "head": "other:b"}),
            ),
            (
                "compare_commits",
                json!({"base": "other:r:b", "head": "main"}),
            ),
            ("get_commit", json!({"sha": "other:b"})),
            ("get_tree", json!({"ref": "other:b"})),
            ("get_file_contents", json!({"path": "a", "ref": "other:b"})),
            ("list_commits", json!({"cursor": "sha=other%3Ab"})),
            ("list_check_runs", json!({"ref": "other:b"})),
            (
                "issue_read",
                json!({"issue_number": 5, "method": "get_sub_issues"}),
            ),
            ("list_tags", json!({"repo": "r/../../x/s"})),
            ("list_tags", json!({"owner": "o/r"})),
        ] {
            let error = github.tool(tool, with(more)).await.expect_err(tool);
            assert!(!error.contains("missing field"), "{tool}: {error}");
            assert_eq!(github.asked().await, [], "{tool}");
        }
        // A label can have a colon, and so can the filter for a fork's pull requests.
        for (tool, more) in [
            ("get_label", json!({"name": "kind:bug"})),
            ("list_pull_requests", json!({"head": "other:b"})),
        ] {
            github.tool(tool, with(more)).await.expect(tool);
        }
        github.asked().await;
    }
    // A redirect is not followed: a repository that has moved may not be in the mask.
    github.answers(ResponseTemplate::new(301).insert_header("location", "/repos/x/s/tags"));
    let error = github.tool("list_tags", with(json!({}))).await;
    assert!(error.expect_err("moved").contains("301"));
    assert_eq!(github.asked().await.len(), 1);
    github.stop().await;
}
