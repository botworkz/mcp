use crate::support::*;
use botwork_mcp_github::tools::actions::ROUTES;
use botwork_mcp_github::GithubServer;
use serde_json::{json, Value};

#[tokio::test]
async fn every_tool_makes_calls_that_github_has() {
    let filters = json!({
        "branch": "b", "head_sha": "s", "event": "push", "status": "failure", "actor": "a", "per_page": 5,
    });
    let mut of_one = filters.clone();
    of_one["workflow"] = json!("ci.yml");
    let samples = [
        ("list_workflow_runs", with(filters)),
        ("list_workflow_runs", with(of_one)),
        ("get_workflow_run", with(json!({"run_id": 5}))),
        (
            "list_workflow_jobs",
            with(json!({"run_id": 5, "filter": "all", "per_page": 5})),
        ),
        ("get_job_log", with(json!({"job_id": 7}))),
        ("get_job_log", with(json!({"job_id": 7, "part": "end"}))),
        ("get_job_log", with(json!({"job_id": 7, "search": "error"}))),
        ("get_job_log", with(json!({"job_id": 7, "from_line": 9}))),
        (
            "list_run_artifacts",
            with(json!({"run_id": 5, "name": "n", "per_page": 5})),
        ),
        ("get_artifact_address", with(json!({"artifact_id": 8}))),
        (
            "list_caches",
            with(
                json!({"key": "k", "ref": "refs/heads/main", "sort": "size_in_bytes", "direction": "desc", "per_page": 5}),
            ),
        ),
        ("get_cache_usage", with(json!({}))),
        (
            "start_workflow",
            with(
                json!({"workflow": "release.yml", "ref": "main", "inputs": {"action": "release"}}),
            ),
        ),
        (
            "start_workflow",
            with(json!({"workflow": "ci.yml", "ref": "main"})),
        ),
        ("allow_fork_run", with(json!({"run_id": 5}))),
        ("list_pending_deployments", with(json!({"run_id": 5}))),
        (
            "review_deployment",
            with(json!({"run_id": 5, "environment_ids": [3], "state": "approved", "comment": "c"})),
        ),
        ("cancel_workflow_run", with(json!({"run_id": 5}))),
        ("rerun", with(json!({"method": "failed_jobs", "run_id": 5}))),
        ("rerun", with(json!({"method": "all_jobs", "run_id": 5}))),
        ("rerun", with(json!({"method": "job", "job_id": 7}))),
    ];
    makes_only_calls_that_github_has(GithubServer::actions_router(), ROUTES, &samples).await;
}

#[tokio::test]
async fn pages_and_never_shows_the_token() {
    pages_and_keeps_the_token("list_workflow_runs", with(json!({})), "name").await;
}

#[tokio::test]
async fn reads_the_logs_of_the_steps_that_failed() {
    let github = Github::with().await;
    let log = github
        .tool("get_job_log", with(json!({"job_id": 7})))
        .await
        .expect("log");
    let failed = log["data"]["failed"].as_array().expect("steps");
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["step"], 2);
    let asked: Vec<_> = github.asked().await.into_iter().map(|a| a.0).collect();
    assert_eq!(
        asked,
        [
            "GET /repos/o/r/actions/jobs/7",
            "GET /repos/o/r/actions/jobs/7/steps/2/logs"
        ]
    );

    for (status, conclusion, want) in [
        ("completed", json!("success"), "`end`"),
        ("in_progress", Value::Null, "so far"),
    ] {
        let job = json!({"status": status, "conclusion": conclusion, "steps": []});
        github.answers(wiremock::ResponseTemplate::new(200).set_body_json(job));
        let error = github
            .tool("get_job_log", with(json!({"job_id": 7})))
            .await
            .expect_err("no step failed");
        assert!(error.contains(want), "{error}");
    }

    // As the job itself, and as a step's log: the state goes along.
    let job = json!({
        "status": "in_progress", "conclusion": null,
        "steps": [{"number": 2, "conclusion": "failure"}],
    });
    github.answers(wiremock::ResponseTemplate::new(200).set_body_json(job));
    let log = github
        .tool("get_job_log", with(json!({"job_id": 7})))
        .await
        .expect("log");
    assert_eq!(log["data"]["status"], "in_progress");
    assert_eq!(log["data"]["conclusion"], Value::Null);
    github.stop().await;
}

#[tokio::test]
async fn a_rerun_is_of_what_was_asked_for() {
    let github = Github::with().await;
    for (method, path) in [
        ("failed_jobs", "runs/5/rerun-failed-jobs"),
        ("all_jobs", "runs/5/rerun"),
        ("job", "jobs/7/rerun"),
    ] {
        let what = with(json!({"method": method, "run_id": 5, "job_id": 7}));
        github.tool("rerun", what).await.expect(method);
        let asked = github.asked().await;
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].0, format!("POST /repos/o/r/actions/{path}"));
    }
    github.stop().await;
}

#[tokio::test]
async fn a_rerun_needs_its_id() {
    let github = Github::with().await;
    let wrong = with(json!({"method": "job", "run_id": 5}));
    let error = github.tool("rerun", wrong).await.expect_err("no job_id");
    assert!(error.contains("job_id is required"), "{error}");
    assert!(github.asked().await.is_empty());
    github.stop().await;
}

#[tokio::test]
async fn a_shared_server_asks_for_a_name() {
    let on = [
        ("get_job_log", with(json!({"job_id": 7, "part": "end"}))),
        ("rerun", with(json!({"method": "all_jobs", "run_id": 5}))),
    ];
    shares(ROUTES, &on, &[]).await;
}

#[tokio::test]
async fn gives_an_artifacts_address_and_a_part_of_a_log() {
    let github = Github::with().await;
    let given = github
        .tool("get_artifact_address", with(json!({"artifact_id": 8})))
        .await;
    assert_eq!(given, Ok(json!({"data": {"address": STORAGE}})));

    github.answers(wiremock::ResponseTemplate::new(200).set_body_string("a\nan Error\nb\n"));
    for (more, log) in [
        (json!({"job_id": 7, "search": "error"}), "2: an Error"),
        (json!({"job_id": 7, "from_line": 2, "lines": 1}), "an Error"),
    ] {
        let answer = github.tool("get_job_log", with(more)).await.expect("log");
        assert_eq!(answer["data"]["log"], log);
    }
    let both = with(json!({"job_id": 7, "search": "e", "from_line": 1}));
    assert!(github.tool("get_job_log", both).await.is_err());
    github.stop().await;
}
