use crate::{
    log::{Part, Tail},
    route::Call,
    server::GithubServer,
    tool::{ToolOutput, ToolResult},
};
use rmcp::{
    handler::server::wrapper::{Json, Parameters},
    tool, tool_router,
};
use serde::Deserialize;
use serde_json::{json, Value};

crate::routes! {
    RUNS = GET "/repos/{}/{}/actions/runs";
    WORKFLOW_RUNS = GET "/repos/{}/{}/actions/workflows/{}/runs";
    RUN = GET "/repos/{}/{}/actions/runs/{}";
    JOBS = GET "/repos/{}/{}/actions/runs/{}/jobs";
    JOB = GET "/repos/{}/{}/actions/jobs/{}";
    JOB_LOG = GET "/repos/{}/{}/actions/jobs/{}/logs";
    STEP_LOG = GET "/repos/{}/{}/actions/jobs/{}/steps/{}/logs";
    ARTIFACTS = GET "/repos/{}/{}/actions/runs/{}/artifacts";
    ARTIFACT_ZIP = GET "/repos/{}/{}/actions/artifacts/{}/zip";
    CACHES = GET "/repos/{}/{}/actions/caches";
    CACHE_USAGE = GET "/repos/{}/{}/actions/cache/usage";
    START = POST "/repos/{}/{}/actions/workflows/{}/dispatches";
    LET_RUN = POST "/repos/{}/{}/actions/runs/{}/approve";
    WAITING = GET "/repos/{}/{}/actions/runs/{}/pending_deployments";
    LET_DEPLOY = POST "/repos/{}/{}/actions/runs/{}/pending_deployments";
    CANCEL = POST "/repos/{}/{}/actions/runs/{}/cancel";
    RERUN = POST "/repos/{}/{}/actions/runs/{}/rerun";
    RERUN_FAILED = POST "/repos/{}/{}/actions/runs/{}/rerun-failed-jobs";
    RERUN_JOB = POST "/repos/{}/{}/actions/jobs/{}/rerun";
}

/// The lines of a log that are given if nothing is said, and the most.
const LINES: usize = 200;
const MOST_LINES: usize = 2_000;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ListWorkflowRunsInput {
    owner: String,
    repo: String,
    /// Only this workflow's: its file name, such as `ci.yml`, or its id
    workflow: Option<String>,
    branch: Option<String>,
    /// The commit that the runs are for, in full
    head_sha: Option<String>,
    /// What started them, such as `push` or `pull_request`
    event: Option<String>,
    /// A status or a conclusion, such as `in_progress`, `queued`, `success` or `failure`
    status: Option<String>,
    actor: Option<String>,
    per_page: Option<u8>,
    /// What an earlier page gave as its cursor, for the next one
    cursor: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct GetWorkflowRunInput {
    owner: String,
    repo: String,
    run_id: u64,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ListWorkflowJobsInput {
    owner: String,
    repo: String,
    run_id: u64,
    /// `latest` (if nothing is said): the last attempt's. `all`: those of earlier ones too
    filter: Option<String>,
    per_page: Option<u8>,
    /// What an earlier page gave as its cursor, for the next one
    cursor: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct GetJobLogInput {
    owner: String,
    repo: String,
    job_id: u64,
    /// `failed` (if nothing is said): each step that failed. `end`: the whole job's log
    part: Option<String>,
    /// How many lines from the end, of each: 200 if nothing is said, at most 2000
    lines: Option<usize>,
    /// Only the lines with this text, in any case, with their numbers. In the whole job's log
    search: Option<String>,
    /// The lines from this one on, counted from 1. In the whole job's log
    from_line: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ListRunArtifactsInput {
    owner: String,
    repo: String,
    run_id: u64,
    /// Only the one with this name
    name: Option<String>,
    per_page: Option<u8>,
    /// What an earlier page gave as its cursor, for the next one
    cursor: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct GetArtifactAddressInput {
    owner: String,
    repo: String,
    artifact_id: u64,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ListCachesInput {
    owner: String,
    repo: String,
    /// Only those whose key starts with this
    key: Option<String>,
    /// Only this branch's, such as `refs/heads/main` or `refs/pull/5/merge`
    r#ref: Option<String>,
    /// `created_at`, `last_accessed_at` or `size_in_bytes`
    sort: Option<String>,
    /// `asc` or `desc`
    direction: Option<String>,
    per_page: Option<u8>,
    /// What an earlier page gave as its cursor, for the next one
    cursor: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct RepoInput {
    owner: String,
    repo: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct StartWorkflowInput {
    owner: String,
    repo: String,
    /// Its file name, such as `ci.yml`, or its id
    workflow: String,
    /// The branch or tag that it runs on
    r#ref: String,
    /// The workflow's own inputs
    inputs: Option<serde_json::Map<String, Value>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct RunInput {
    owner: String,
    repo: String,
    run_id: u64,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ReviewDeploymentInput {
    owner: String,
    repo: String,
    run_id: u64,
    /// The environments' ids, as list_pending_deployments has them
    environment_ids: Vec<u64>,
    /// `approved` or `rejected`
    state: String,
    comment: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct RerunInput {
    owner: String,
    repo: String,
    /// `failed_jobs` or `all_jobs` of a run, or one `job`: each with those that depend on it
    method: String,
    /// For `failed_jobs` and `all_jobs`
    run_id: Option<u64>,
    /// For `job`
    job_id: Option<u64>,
}

/// GitHub's answer without what makes a list of runs too long to read: whole repositories
/// in each run, and the addresses of other calls. A page for people (`html_url`) stays.
fn short(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            fields.retain(|name, _| {
                !matches!(name.as_str(), "repository" | "head_repository")
                    && (name == "html_url" || name != "url" && !name.ends_with("_url"))
            });
            fields.values_mut().for_each(short);
        }
        Value::Array(items) => items.iter_mut().for_each(short),
        _ => {}
    }
}

impl GithubServer {
    async fn read(&self, call: Call) -> ToolResult {
        let Json(mut out) = self.client.tool(call).await?;
        short(&mut out.data);
        Ok(Json(out))
    }

    async fn log(&self, call: Call, part: Part, lines: usize) -> Result<Tail, String> {
        self.client
            .log(call, Tail::new(part, lines))
            .await
            .map_err(|e| e.to_string())
    }
}

#[tool_router(router = actions_router, vis = "pub")]
impl GithubServer {
    #[tool(
        name = "list_workflow_runs",
        description = "List a repository's CI runs, the newest first",
        annotations(read_only_hint = true)
    )]
    async fn list_workflow_runs(
        &self,
        Parameters(input): Parameters<ListWorkflowRunsInput>,
    ) -> ToolResult {
        let call = match &input.workflow {
            Some(workflow) => WORKFLOW_RUNS.call(&[&input.owner, &input.repo, workflow]),
            None => RUNS.call(&[&input.owner, &input.repo]),
        };
        let call = call
            .per_page(input.per_page)
            .query("branch", input.branch)
            .query("head_sha", input.head_sha)
            .query("event", input.event)
            .query("status", input.status)
            .query("actor", input.actor)
            .cursor(input.cursor);
        self.read(call).await
    }

    #[tool(
        name = "get_workflow_run",
        description = "Get a CI run: its state, commit and attempt",
        annotations(read_only_hint = true)
    )]
    async fn get_workflow_run(
        &self,
        Parameters(input): Parameters<GetWorkflowRunInput>,
    ) -> ToolResult {
        let call = RUN.call(&[&input.owner, &input.repo, &input.run_id]);
        self.read(call).await
    }

    #[tool(
        name = "list_workflow_jobs",
        description = "List a CI run's jobs, with their steps and how each ended",
        annotations(read_only_hint = true)
    )]
    async fn list_workflow_jobs(
        &self,
        Parameters(input): Parameters<ListWorkflowJobsInput>,
    ) -> ToolResult {
        let call = JOBS
            .call(&[&input.owner, &input.repo, &input.run_id])
            .per_page(input.per_page)
            .query("filter", input.filter)
            .cursor(input.cursor);
        self.read(call).await
    }

    #[tool(
        name = "get_job_log",
        description = "Read a finished CI job's log: the end of each step that failed, or of the whole job, or the lines with a text, or from a line on",
        annotations(read_only_hint = true)
    )]
    async fn get_job_log(&self, Parameters(input): Parameters<GetJobLogInput>) -> ToolResult {
        let (owner, repo, job) = (&input.owner, &input.repo, &input.job_id);
        let lines = input.lines.unwrap_or(LINES).clamp(1, MOST_LINES);
        let part = match (input.search, input.from_line) {
            (Some(_), Some(_)) => return Err("search or from_line, not both".to_string()),
            (Some(text), None) => Some(Part::With(text)),
            (None, Some(line)) => Some(Part::From(line)),
            (None, None) => None,
        };
        if let Some(part) = part {
            let call = JOB_LOG.call(&[owner, repo, job]);
            let log = self.log(call, part, lines).await?;
            let data = json!({"lines_before": log.left_out(), "log": log.text()});
            return Ok(Json(ToolOutput::from(data)));
        }
        match input.part.as_deref().unwrap_or("failed") {
            "end" => {
                let call = JOB_LOG.call(&[owner, repo, job]);
                let log = self.log(call, Part::End, lines).await?;
                let data = json!({"lines_before": log.left_out(), "log": log.text()});
                Ok(Json(ToolOutput::from(data)))
            }
            "failed" => {
                let answer = self.client.send(JOB.call(&[owner, repo, job])).await;
                let body = answer.map_err(|e| e.to_string())?.body;
                let steps = body["steps"].as_array().map_or(&[][..], Vec::as_slice);
                let mut failed = Vec::new();
                for step in steps.iter().filter(|s| s["conclusion"] == "failure") {
                    let number = step["number"].as_u64().ok_or("a step has no number")?;
                    let call = STEP_LOG.call(&[owner, repo, job, &number]);
                    let (number, name) = (json!(number), &step["name"]);
                    // One that can't be read doesn't take the others with it.
                    failed.push(match self.log(call, Part::End, lines).await {
                        Ok(log) => json!({
                            "step": number,
                            "name": name,
                            "lines_before": log.left_out(),
                            "log": log.text(),
                        }),
                        Err(error) => json!({"step": number, "name": name, "error": error}),
                    });
                }
                if failed.is_empty() {
                    return Err(if body["status"] == "completed" {
                        format!(
                            "no step failed, and the job's conclusion is {}: `end` has the end of its log",
                            body["conclusion"]
                        )
                    } else {
                        format!("no step has failed so far: the job is {}", body["status"])
                    });
                }
                Ok(Json(ToolOutput::from(json!({
                    "name": body["name"],
                    "status": body["status"],
                    "conclusion": body["conclusion"],
                    "failed": failed,
                }))))
            }
            other => Err(format!("unsupported part: {other}")),
        }
    }

    #[tool(
        name = "list_run_artifacts",
        description = "List a CI run's artifacts, with their sizes",
        annotations(read_only_hint = true)
    )]
    async fn list_run_artifacts(
        &self,
        Parameters(input): Parameters<ListRunArtifactsInput>,
    ) -> ToolResult {
        let call = ARTIFACTS
            .call(&[&input.owner, &input.repo, &input.run_id])
            .per_page(input.per_page)
            .query("name", input.name)
            .cursor(input.cursor);
        self.read(call).await
    }

    #[tool(
        name = "get_artifact_address",
        description = "Get an address to fetch an artifact from, as a zip, with curl and no login. It ends after some minutes, and whoever has it can fetch the artifact: don't pass it on",
        annotations(read_only_hint = true)
    )]
    async fn get_artifact_address(
        &self,
        Parameters(input): Parameters<GetArtifactAddressInput>,
    ) -> ToolResult {
        let call = ARTIFACT_ZIP.call(&[&input.owner, &input.repo, &input.artifact_id]);
        let address = self.client.address(call).await;
        let address = address.map_err(|e| e.to_string())?;
        Ok(Json(ToolOutput::from(json!({"address": address.as_str()}))))
    }

    #[tool(
        name = "list_caches",
        description = "List the caches of a repository's CI, with their keys, branches and sizes",
        annotations(read_only_hint = true)
    )]
    async fn list_caches(&self, Parameters(input): Parameters<ListCachesInput>) -> ToolResult {
        let call = CACHES
            .call(&[&input.owner, &input.repo])
            .per_page(input.per_page)
            .query("key", input.key)
            .query("ref", input.r#ref)
            .query("sort", input.sort)
            .query("direction", input.direction)
            .cursor(input.cursor);
        self.read(call).await
    }

    #[tool(
        name = "get_cache_usage",
        description = "Get how much a repository's CI caches use in all",
        annotations(read_only_hint = true)
    )]
    async fn get_cache_usage(&self, Parameters(input): Parameters<RepoInput>) -> ToolResult {
        let call = CACHE_USAGE.call(&[&input.owner, &input.repo]);
        self.read(call).await
    }

    #[tool(
        name = "start_workflow",
        description = "Start a workflow that has a workflow_dispatch, which can make a release: needs the user's yes for this one, each time. The answer has its run's id",
        annotations(read_only_hint = false, destructive_hint = true)
    )]
    async fn start_workflow(
        &self,
        Parameters(input): Parameters<StartWorkflowInput>,
    ) -> ToolResult {
        let call = START
            .call(&[&input.owner, &input.repo, &input.workflow])
            .note(&input.workflow)
            .note(&input.r#ref)
            .body(json!({
                "ref": input.r#ref,
                "inputs": input.inputs,
                "return_run_details": true,
            }));
        self.client.tool(call).await
    }

    #[tool(
        name = "allow_fork_run",
        description = "Let the CI run of a first-time contributor's pull request start. It runs their code: needs the user's yes for this run, each time",
        annotations(read_only_hint = false, destructive_hint = true)
    )]
    async fn allow_fork_run(&self, Parameters(input): Parameters<RunInput>) -> ToolResult {
        let call = LET_RUN.call(&[&input.owner, &input.repo, &input.run_id]);
        self.client.tool(call).await
    }

    #[tool(
        name = "list_pending_deployments",
        description = "List the environments that a CI run waits for somebody to allow",
        annotations(read_only_hint = true)
    )]
    async fn list_pending_deployments(
        &self,
        Parameters(input): Parameters<RunInput>,
    ) -> ToolResult {
        let call = WAITING.call(&[&input.owner, &input.repo, &input.run_id]);
        self.read(call).await
    }

    #[tool(
        name = "review_deployment",
        description = "Let a CI run go on into an environment that it waits for, or refuse it. Needs the user's yes for this run, each time",
        annotations(read_only_hint = false, destructive_hint = true)
    )]
    async fn review_deployment(
        &self,
        Parameters(input): Parameters<ReviewDeploymentInput>,
    ) -> ToolResult {
        let call = LET_DEPLOY
            .call(&[&input.owner, &input.repo, &input.run_id])
            .note(&input.state)
            .body(json!({
                "environment_ids": input.environment_ids,
                "state": input.state,
                "comment": input.comment,
            }));
        self.client.tool(call).await
    }

    #[tool(
        name = "cancel_workflow_run",
        description = "Cancel a CI run",
        annotations(read_only_hint = false, destructive_hint = true)
    )]
    async fn cancel_workflow_run(&self, Parameters(input): Parameters<RunInput>) -> ToolResult {
        let call = CANCEL.call(&[&input.owner, &input.repo, &input.run_id]);
        self.client.tool(call).await
    }

    #[tool(
        name = "rerun",
        description = "Run a finished CI run again: its failed jobs, all of them, or one job",
        annotations(read_only_hint = false, destructive_hint = false)
    )]
    async fn rerun(&self, Parameters(input): Parameters<RerunInput>) -> ToolResult {
        let (route, id, name) = match input.method.as_str() {
            "failed_jobs" => (RERUN_FAILED, input.run_id, "run_id"),
            "all_jobs" => (RERUN, input.run_id, "run_id"),
            "job" => (RERUN_JOB, input.job_id, "job_id"),
            other => return Err(format!("unsupported method: {other}")),
        };
        let id = id.ok_or_else(|| format!("{name} is required for {}", input.method))?;
        let call = route.call(&[&input.owner, &input.repo, &id]);
        self.client.tool(call).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_out_repositories_and_addresses() {
        let mut runs = json!({"total_count": 1, "workflow_runs": [{
            "id": 1, "url": "u", "jobs_url": "j", "html_url": "h",
            "repository": {"id": 2}, "head_repository": {"id": 3},
            "actor": {"login": "a", "avatar_url": "x"},
        }]});
        short(&mut runs);
        assert_eq!(
            runs,
            json!({"total_count": 1, "workflow_runs": [
                {"id": 1, "html_url": "h", "actor": {"login": "a"}},
            ]})
        );
    }
}
