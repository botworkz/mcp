use crate::{
    pick::{CHECK_RUN, COMMENT},
    server::GithubServer,
    tool::{ToolOutput, ToolResult},
};
use rmcp::{
    handler::server::wrapper::{Json, Parameters},
    tool, tool_router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

crate::routes! {
    PULLS = GET "/repos/{}/{}/pulls";
    PULL = GET "/repos/{}/{}/pulls/{}";
    FILES = GET "/repos/{}/{}/pulls/{}/files";
    REVIEW_COMMENTS = GET "/repos/{}/{}/pulls/{}/comments";
    REVIEWS = GET "/repos/{}/{}/pulls/{}/reviews";
    REVIEW = GET "/repos/{}/{}/pulls/{}/reviews/{}";
    COMMENTS = GET "/repos/{}/{}/issues/{}/comments";
    STATUS = GET "/repos/{}/{}/commits/{}/status";
    CHECK_RUNS = GET "/repos/{}/{}/commits/{}/check-runs";
    CREATE = POST "/repos/{}/{}/pulls";
    UPDATE = PATCH "/repos/{}/{}/pulls/{}";
    UPDATE_BRANCH = PUT "/repos/{}/{}/pulls/{}/update-branch";
    MERGE = PUT "/repos/{}/{}/pulls/{}/merge";
    CREATE_REVIEW = POST "/repos/{}/{}/pulls/{}/reviews";
    SUBMIT_REVIEW = POST "/repos/{}/{}/pulls/{}/reviews/{}/events";
    DELETE_REVIEW = DELETE "/repos/{}/{}/pulls/{}/reviews/{}";
    UPDATE_COMMENT = PATCH "/repos/{}/{}/pulls/comments/{}";
    ASK_REVIEW = POST "/repos/{}/{}/pulls/{}/requested_reviewers";
    UNASK_REVIEW = DELETE "/repos/{}/{}/pulls/{}/requested_reviewers";
    REPLY = POST "/repos/{}/{}/pulls/{}/comments/{}/replies";
}

/// What a list says of a pull request. `pull_request_read` has the rest.
pub const PULL_IN_A_LIST: &[&str] = &[
    "number",
    "title",
    "state",
    "draft",
    "user.login",
    "labels.name",
    "assignees.login",
    "requested_reviewers.login",
    "milestone.title",
    "head.label",
    "head.ref",
    "head.sha",
    "base.ref",
    "auto_merge.merge_method",
    "created_at",
    "updated_at",
    "closed_at",
    "merged_at",
];
/// And of what a pull request has: its files with their diffs, its comments on lines, its
/// reviews, and its head's statuses.
pub const FILE: &[&str] = &[
    "filename",
    "previous_filename",
    "status",
    "additions",
    "deletions",
    "changes",
    "sha",
    "patch",
];
pub const REVIEW_COMMENT: &[&str] = &[
    "id",
    "pull_request_review_id",
    "in_reply_to_id",
    "user.login",
    "body",
    "path",
    "start_line",
    "line",
    "original_start_line",
    "original_line",
    "start_side",
    "side",
    "commit_id",
    "original_commit_id",
    "diff_hunk",
    "created_at",
    "updated_at",
];
pub const REVIEW_IN_A_LIST: &[&str] = &[
    "id",
    "user.login",
    "state",
    "body",
    "commit_id",
    "submitted_at",
];
pub const STATUS_OF_A_HEAD: &[&str] = &[
    "state",
    "sha",
    "total_count",
    "statuses.context",
    "statuses.state",
    "statuses.description",
    "statuses.target_url",
    "statuses.updated_at",
];

/// REST can put comments in a review only as it is made, so this is GraphQL's.
const ADD_THREAD: &str = "mutation($input: AddPullRequestReviewThreadInput!) {
  addPullRequestReviewThread(input: $input) {
    thread { id path line comments(first: 1) { nodes { databaseId url } } }
  }
}";

/// What follows is GraphQL's alone too: whether a thread is resolved, and a draft.
const THREADS: &str =
    "query($owner: String!, $repo: String!, $number: Int!, $first: Int!, $after: String) {
  repository(owner: $owner, name: $repo) { pullRequest(number: $number) {
    reviewThreads(first: $first, after: $after) {
      pageInfo { hasNextPage endCursor }
      nodes {
        id isResolved isOutdated path line originalLine diffSide
        comments(first: 30) { totalCount nodes { databaseId url createdAt author { login } body } }
      }
    }
  } }
}";
const THREADS_PULL: &str = "query($id: ID!) {
  node(id: $id) { ... on PullRequestReviewThread {
    pullRequest { number repository { nameWithOwner } }
  } }
}";
const RESOLVE: &str = "mutation($id: ID!) {
  done: resolveReviewThread(input: {threadId: $id}) { thread { id isResolved } }
}";
const UNRESOLVE: &str = "mutation($id: ID!) {
  done: unresolveReviewThread(input: {threadId: $id}) { thread { id isResolved } }
}";
const READY: &str = "mutation($id: ID!) {
  done: markPullRequestReadyForReview(input: {pullRequestId: $id}) { pullRequest { number isDraft } }
}";
const DRAFT: &str = "mutation($id: ID!) {
  done: convertPullRequestToDraft(input: {pullRequestId: $id}) { pullRequest { number isDraft } }
}";

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ListReviewThreadsInput {
    owner: String,
    repo: String,
    pull_number: u64,
    per_page: Option<u8>,
    /// What an earlier page gave as its cursor, for the next one
    cursor: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ResolveReviewThreadInput {
    owner: String,
    repo: String,
    pull_number: u64,
    /// As list_review_threads has it
    thread_id: String,
    /// `false` opens it again
    resolved: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct SetDraftInput {
    owner: String,
    repo: String,
    pull_number: u64,
    /// `false` makes it ready for review
    draft: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct UpdateReviewCommentInput {
    owner: String,
    repo: String,
    comment_id: u64,
    /// The whole new text
    body: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ReviewersWriteInput {
    owner: String,
    repo: String,
    pull_number: u64,
    /// `add` or `remove`
    method: String,
    #[serde(default)]
    reviewers: Vec<String>,
    /// Teams of the repository's organisation, by their short names
    #[serde(default)]
    team_reviewers: Vec<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ListPullsInput {
    owner: String,
    repo: String,
    per_page: Option<u8>,
    /// What an earlier page gave as its cursor, for the next one
    cursor: Option<String>,
    /// `open`, `closed` or `all`
    state: Option<String>,
    base: Option<String>,
    /// `user:branch`
    head: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct PullReadInput {
    owner: String,
    repo: String,
    pull_number: u64,
    /// `get`, `get_diff`, `get_status`, `get_files`, `get_review_comments`, `get_reviews`, `get_comments` or `get_check_runs`
    method: String,
    page: Option<u16>,
    per_page: Option<u8>,
    /// What an earlier page gave as its cursor, for the next one
    cursor: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct CreatePullRequestInput {
    owner: String,
    repo: String,
    title: String,
    head: String,
    base: String,
    body: Option<String>,
    draft: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct UpdatePullRequestInput {
    owner: String,
    repo: String,
    pull_number: u64,
    title: Option<String>,
    body: Option<String>,
    /// `open` or `closed`
    state: Option<String>,
    base: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct UpdatePullRequestBranchInput {
    owner: String,
    repo: String,
    pull_number: u64,
    expected_head_sha: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct MergePullRequestInput {
    owner: String,
    repo: String,
    pull_number: u64,
    commit_title: Option<String>,
    commit_message: Option<String>,
    /// `merge`, `squash` or `rebase`
    merge_method: Option<String>,
    /// The head that was looked at: if there is a newer one, nothing is merged
    sha: Option<String>,
}

/// A comment on a line, or on several from `start_line` to `line`
#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
struct ReviewComment {
    path: String,
    body: String,
    line: u64,
    /// `RIGHT`, the new side, or `LEFT`
    #[serde(skip_serializing_if = "Option::is_none")]
    side: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    start_line: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    start_side: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct PullRequestReviewWriteInput {
    owner: String,
    repo: String,
    pull_number: u64,
    /// `create`, or for a review that is pending, `submit_pending` or `delete_pending`
    method: String,
    /// The pending review
    review_id: Option<u64>,
    /// `APPROVE`, `REQUEST_CHANGES` or `COMMENT`. `create` without it leaves the review pending, seen by its author alone
    event: Option<String>,
    body: Option<String>,
    /// For `create`
    comments: Option<Vec<ReviewComment>>,
    /// For `create`: the commit that was looked at. Without it, the newest
    commit_id: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct AddCommentToPendingReviewInput {
    owner: String,
    repo: String,
    pull_number: u64,
    review_id: u64,
    body: String,
    path: String,
    /// Without it, the comment is on the whole file
    line: Option<u64>,
    /// `RIGHT`, the new side, or `LEFT`
    side: Option<String>,
    /// The first of several lines
    start_line: Option<u64>,
    start_side: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct AddReplyToPullRequestCommentInput {
    owner: String,
    repo: String,
    pull_number: u64,
    comment_id: u64,
    body: String,
}

impl GithubServer {
    async fn ask(
        &self,
        repo: (&str, &str, u64),
        query: &'static str,
        variables: Value,
    ) -> Result<Value, String> {
        let answer = self.client.graphql(repo, query, variables).await;
        answer.map_err(|e| e.to_string())
    }

    async fn change(
        &self,
        repo: (&str, &str, u64),
        query: &'static str,
        variables: Value,
    ) -> ToolResult {
        let mut answer = self.ask(repo, query, variables).await?;
        Ok(Json(ToolOutput::from(answer["done"].take())))
    }
}

#[tool_router(router = pulls_router, vis = "pub")]
impl GithubServer {
    #[tool(
        name = "list_pull_requests",
        description = "List pull requests: of each its number, title, state, author, labels, branches and dates. `pull_request_read` has the rest",
        annotations(read_only_hint = true)
    )]
    async fn list_pull_requests(
        &self,
        Parameters(input): Parameters<ListPullsInput>,
    ) -> ToolResult {
        let call = PULLS
            .call(&[&input.owner, &input.repo])
            .per_page(input.per_page)
            .query("state", input.state)
            .query("base", input.base)
            .query("head", input.head)
            .cursor(input.cursor)
            .only(PULL_IN_A_LIST);
        self.client.tool(call).await
    }

    #[tool(
        name = "pull_request_read",
        description = "Read pull request data",
        annotations(read_only_hint = true)
    )]
    async fn pull_request_read(&self, Parameters(input): Parameters<PullReadInput>) -> ToolResult {
        let of_pull: &[&(dyn std::fmt::Display + Sync)] =
            &[&input.owner, &input.repo, &input.pull_number];
        let pull = PULL.call(of_pull);
        let call = match input.method.as_str() {
            "get" => return self.client.tool(pull).await,
            "get_diff" => {
                let diff = pull.accept("application/vnd.github.diff");
                return self.client.tool(diff).await;
            }
            "get_files" => FILES.call(of_pull).only(FILE),
            "get_review_comments" => REVIEW_COMMENTS.call(of_pull).only(REVIEW_COMMENT),
            "get_reviews" => REVIEWS.call(of_pull).only(REVIEW_IN_A_LIST),
            "get_comments" => COMMENTS.call(of_pull).only(COMMENT),
            // GitHub has these by commit, so they are those of the head.
            method @ ("get_status" | "get_check_runs") => {
                let pull = self.client.send(pull).await.map_err(|e| e.to_string())?;
                let head = pull.body["head"]["sha"]
                    .as_str()
                    .ok_or("GitHub's answer has no head")?;
                let of_head: &[&(dyn std::fmt::Display + Sync)] =
                    &[&input.owner, &input.repo, &head];
                if method == "get_status" {
                    STATUS.call(of_head).only(STATUS_OF_A_HEAD)
                } else {
                    CHECK_RUNS.call(of_head).only_of("check_runs", CHECK_RUN)
                }
            }
            other => return Err(format!("unsupported method: {other}")),
        };
        let call = call
            .query("page", input.page)
            .per_page(input.per_page)
            .cursor(input.cursor);
        self.client.tool(call).await
    }

    #[tool(
        name = "list_review_threads",
        description = "List a pull request's review threads: whether each is resolved or outdated, and its comments",
        annotations(read_only_hint = true)
    )]
    async fn list_review_threads(
        &self,
        Parameters(input): Parameters<ListReviewThreadsInput>,
    ) -> ToolResult {
        let variables = json!({
            "owner": input.owner,
            "repo": input.repo,
            "number": input.pull_number,
            "first": input.per_page.unwrap_or(30).clamp(1, 100),
            "after": input.cursor,
        });
        let repo = (input.owner.as_str(), input.repo.as_str(), input.pull_number);
        let mut answer = self.ask(repo, THREADS, variables).await?;
        let threads = &mut answer["repository"]["pullRequest"]["reviewThreads"];
        let page = &threads["pageInfo"];
        let next = page["hasNextPage"] == true;
        let cursor = page["endCursor"].as_str().filter(|_| next);
        let cursor = cursor.map(str::to_string);
        let mut out = ToolOutput::from(threads["nodes"].take());
        out.cursor = cursor;
        Ok(Json(out))
    }

    #[tool(
        name = "resolve_review_thread",
        description = "Mark a review's thread as resolved, or open it again",
        annotations(read_only_hint = false, destructive_hint = false)
    )]
    async fn resolve_review_thread(
        &self,
        Parameters(input): Parameters<ResolveReviewThreadInput>,
    ) -> ToolResult {
        let repo = (input.owner.as_str(), input.repo.as_str(), input.pull_number);
        let id = json!({"id": input.thread_id});
        // The id alone would do for GitHub, and the log would then say what isn't so.
        let of = self.ask(repo, THREADS_PULL, id.clone()).await?;
        let pull = &of["node"]["pullRequest"];
        let name = pull["repository"]["nameWithOwner"].as_str();
        if pull["number"] != input.pull_number
            || !name.is_some_and(|n| n.eq_ignore_ascii_case(&format!("{}/{}", repo.0, repo.1)))
        {
            return Err("that thread isn't in this pull request".to_string());
        }
        let query = if input.resolved { RESOLVE } else { UNRESOLVE };
        self.change(repo, query, id).await
    }

    #[tool(
        name = "set_draft",
        description = "Make a draft ready for review, or a pull request a draft again",
        annotations(read_only_hint = false, destructive_hint = false)
    )]
    async fn set_draft(&self, Parameters(input): Parameters<SetDraftInput>) -> ToolResult {
        let repo = (input.owner.as_str(), input.repo.as_str(), input.pull_number);
        let pull = PULL.call(&[&input.owner, &input.repo, &input.pull_number]);
        let pull = self.client.send(pull).await.map_err(|e| e.to_string())?;
        let id = pull.body["node_id"]
            .as_str()
            .ok_or("GitHub's answer has no node_id for the pull request")?;
        let query = if input.draft { DRAFT } else { READY };
        self.change(repo, query, json!({"id": id})).await
    }

    #[tool(
        name = "update_review_comment",
        description = "Change the text of a comment on a line",
        annotations(read_only_hint = false, destructive_hint = true)
    )]
    async fn update_review_comment(
        &self,
        Parameters(input): Parameters<UpdateReviewCommentInput>,
    ) -> ToolResult {
        let call = UPDATE_COMMENT
            .call(&[&input.owner, &input.repo, &input.comment_id])
            .body(json!({"body": input.body}));
        self.client.tool(call).await
    }

    #[tool(
        name = "reviewers_write",
        description = "Ask people or teams for a review, or take the request back",
        annotations(read_only_hint = false, destructive_hint = false)
    )]
    async fn reviewers_write(
        &self,
        Parameters(input): Parameters<ReviewersWriteInput>,
    ) -> ToolResult {
        let route = match input.method.as_str() {
            "add" => ASK_REVIEW,
            "remove" => UNASK_REVIEW,
            other => return Err(format!("unsupported method: {other}")),
        };
        let call = route
            .call(&[&input.owner, &input.repo, &input.pull_number])
            .body(json!({
                "reviewers": input.reviewers,
                "team_reviewers": input.team_reviewers,
            }));
        self.client.tool(call).await
    }

    #[tool(
        name = "create_pull_request",
        description = "Create pull request",
        annotations(read_only_hint = false, destructive_hint = false)
    )]
    async fn create_pull_request(
        &self,
        Parameters(input): Parameters<CreatePullRequestInput>,
    ) -> ToolResult {
        let call = CREATE.call(&[&input.owner, &input.repo]).body(json!({
            "title": input.title,
            "head": input.head,
            "base": input.base,
            "body": input.body,
            "draft": input.draft,
        }));
        self.client.tool(call).await
    }

    #[tool(
        name = "update_pull_request",
        description = "Update pull request. What isn't given stays as it is",
        annotations(read_only_hint = false, destructive_hint = false)
    )]
    async fn update_pull_request(
        &self,
        Parameters(input): Parameters<UpdatePullRequestInput>,
    ) -> ToolResult {
        let call = UPDATE
            .call(&[&input.owner, &input.repo, &input.pull_number])
            .body(json!({
                "title": input.title,
                "body": input.body,
                "state": input.state,
                "base": input.base,
            }));
        self.client.tool(call).await
    }

    #[tool(
        name = "update_pull_request_branch",
        description = "Update pull request branch with its base",
        annotations(read_only_hint = false, destructive_hint = false)
    )]
    async fn update_pull_request_branch(
        &self,
        Parameters(input): Parameters<UpdatePullRequestBranchInput>,
    ) -> ToolResult {
        let call = UPDATE_BRANCH
            .call(&[&input.owner, &input.repo, &input.pull_number])
            .body(json!({"expected_head_sha": input.expected_head_sha}));
        self.client.tool(call).await
    }

    #[tool(
        name = "merge_pull_request",
        description = "Merge pull request",
        annotations(read_only_hint = false, destructive_hint = true)
    )]
    async fn merge_pull_request(
        &self,
        Parameters(input): Parameters<MergePullRequestInput>,
    ) -> ToolResult {
        let call = MERGE
            .call(&[&input.owner, &input.repo, &input.pull_number])
            .body(json!({
                "commit_title": input.commit_title,
                "commit_message": input.commit_message,
                "merge_method": input.merge_method,
                "sha": input.sha,
            }));
        self.client.tool(call).await
    }

    #[tool(
        name = "pull_request_review_write",
        description = "Create a pull request review, with comments on lines, or submit or delete a pending one",
        annotations(read_only_hint = false, destructive_hint = false)
    )]
    async fn pull_request_review_write(
        &self,
        Parameters(input): Parameters<PullRequestReviewWriteInput>,
    ) -> ToolResult {
        let call = match (input.method.as_str(), input.review_id) {
            ("create", _) => CREATE_REVIEW
                .call(&[&input.owner, &input.repo, &input.pull_number])
                .body(json!({
                    "event": input.event,
                    "body": input.body,
                    "comments": input.comments,
                    "commit_id": input.commit_id,
                })),
            ("submit_pending", Some(_)) if input.event.is_none() => {
                return Err("event is required for submit_pending".to_string())
            }
            ("submit_pending", Some(id)) => SUBMIT_REVIEW
                .call(&[&input.owner, &input.repo, &input.pull_number, &id])
                .body(json!({"event": input.event, "body": input.body})),
            ("delete_pending", Some(id)) => {
                DELETE_REVIEW.call(&[&input.owner, &input.repo, &input.pull_number, &id])
            }
            ("submit_pending" | "delete_pending", None) => {
                return Err("review_id is required for a pending review".to_string())
            }
            (other, _) => return Err(format!("unsupported method: {other}")),
        };
        self.client.tool(call).await
    }

    #[tool(
        name = "add_comment_to_pending_review",
        description = "Add comment to pending review",
        annotations(read_only_hint = false, destructive_hint = false)
    )]
    async fn add_comment_to_pending_review(
        &self,
        Parameters(input): Parameters<AddCommentToPendingReviewInput>,
    ) -> ToolResult {
        let review = REVIEW.call(&[
            &input.owner,
            &input.repo,
            &input.pull_number,
            &input.review_id,
        ]);
        let review = self.client.send(review).await.map_err(|e| e.to_string())?;
        let review = review.body["node_id"]
            .as_str()
            .ok_or("GitHub's answer has no node_id for the review")?;
        let mut thread = json!({
            "pullRequestReviewId": review,
            "path": input.path,
            "body": input.body,
            "line": input.line,
            "side": input.side,
            "startLine": input.start_line,
            "startSide": input.start_side,
            "subjectType": if input.line.is_some() { "LINE" } else { "FILE" },
        });
        if let Value::Object(fields) = &mut thread {
            fields.retain(|_, value| !value.is_null());
        }
        let added = self
            .client
            .graphql(
                (&input.owner, &input.repo, input.pull_number),
                ADD_THREAD,
                json!({"input": thread}),
            )
            .await
            .map_err(|e| e.to_string())?;
        // GitHub says no error for a line that it can't put a comment on.
        if added["addPullRequestReviewThread"]["thread"].is_null() {
            return Err(
                "GitHub made no comment: is the line in the pull request's diff, on that side?"
                    .to_string(),
            );
        }
        Ok(Json(ToolOutput::from(added)))
    }

    #[tool(
        name = "add_reply_to_pull_request_comment",
        description = "Add reply to pull request comment",
        annotations(read_only_hint = false, destructive_hint = false)
    )]
    async fn add_reply_to_pull_request_comment(
        &self,
        Parameters(input): Parameters<AddReplyToPullRequestCommentInput>,
    ) -> ToolResult {
        let call = REPLY
            .call(&[
                &input.owner,
                &input.repo,
                &input.pull_number,
                &input.comment_id,
            ])
            .body(json!({"body": input.body}));
        self.client.tool(call).await
    }
}
