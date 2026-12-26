use crate::{
    pick::{COMMENT, ISSUE},
    server::GithubServer,
    tool::ToolResult,
};
use rmcp::{handler::server::wrapper::Parameters, tool, tool_router};
use serde::Deserialize;
use serde_json::json;

crate::routes! {
    ISSUES = GET "/repos/{}/{}/issues";
    ONE = GET "/repos/{}/{}/issues/{}";
    COMMENTS = GET "/repos/{}/{}/issues/{}/comments";
    SUB_ISSUES = GET "/repos/{}/{}/issues/{}/sub_issues";
    LABELS = GET "/repos/{}/{}/issues/{}/labels";
    CREATE = POST "/repos/{}/{}/issues";
    UPDATE = PATCH "/repos/{}/{}/issues/{}";
    ADD_COMMENT = POST "/repos/{}/{}/issues/{}/comments";
    UPDATE_COMMENT = PATCH "/repos/{}/{}/issues/comments/{}";
    ADD_LABELS = POST "/repos/{}/{}/issues/{}/labels";
    REMOVE_LABEL = DELETE "/repos/{}/{}/issues/{}/labels/{}";
    ASSIGN = POST "/repos/{}/{}/issues/{}/assignees";
    UNASSIGN = DELETE "/repos/{}/{}/issues/{}/assignees";
    ADD_SUB_ISSUE = POST "/repos/{}/{}/issues/{}/sub_issues";
}

/// What a list says of an issue's labels.
pub const LABEL_IN_A_LIST: &[&str] = &["name", "description", "color"];

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ListIssuesInput {
    owner: String,
    repo: String,
    per_page: Option<u8>,
    /// What an earlier page gave as its cursor, for the next one
    cursor: Option<String>,
    /// `open`, `closed` or `all`
    state: Option<String>,
    labels: Option<Vec<String>>,
    since: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct IssueReadInput {
    owner: String,
    repo: String,
    issue_number: u64,
    /// `get`, `get_comments`, `get_sub_issues` or `get_labels`
    method: String,
    page: Option<u16>,
    per_page: Option<u8>,
    /// What an earlier page gave as its cursor, for the next one
    cursor: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct IssueWriteInput {
    owner: String,
    repo: String,
    /// `create` or `update`
    method: String,
    /// For `update`
    issue_number: Option<u64>,
    title: Option<String>,
    body: Option<String>,
    /// For `update`: `open` or `closed`
    state: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct AddIssueCommentInput {
    owner: String,
    repo: String,
    issue_number: u64,
    body: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct SubIssueWriteInput {
    owner: String,
    repo: String,
    issue_number: u64,
    /// The sub-issue's id, which is not its number
    sub_issue_id: u64,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct UpdateIssueCommentInput {
    owner: String,
    repo: String,
    comment_id: u64,
    /// The whole new text
    body: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct LabelWriteInput {
    owner: String,
    repo: String,
    /// An issue's or a pull request's
    issue_number: u64,
    /// `add` or `remove`
    method: String,
    label: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct AssigneesWriteInput {
    owner: String,
    repo: String,
    /// An issue's or a pull request's
    issue_number: u64,
    /// `add` or `remove`
    method: String,
    assignees: Vec<String>,
}

#[tool_router(router = issues_router, vis = "pub")]
impl GithubServer {
    #[tool(
        name = "list_issues",
        description = "List repository issues, pull requests among them: of each its number, title, state, author, labels and dates. `issue_read` has the rest",
        annotations(read_only_hint = true)
    )]
    async fn list_issues(&self, Parameters(input): Parameters<ListIssuesInput>) -> ToolResult {
        let call = ISSUES
            .call(&[&input.owner, &input.repo])
            .per_page(input.per_page)
            .query("state", input.state)
            .query("labels", input.labels.map(|l| l.join(",")))
            .query("since", input.since)
            .cursor(input.cursor)
            .only(ISSUE);
        self.client.tool(call).await
    }

    #[tool(
        name = "issue_read",
        description = "Read an issue, or its comments, sub-issues or labels. Of a sub-issue it says what `list_issues` does",
        annotations(read_only_hint = true)
    )]
    async fn issue_read(&self, Parameters(input): Parameters<IssueReadInput>) -> ToolResult {
        let issue: &[&(dyn std::fmt::Display + Sync)] =
            &[&input.owner, &input.repo, &input.issue_number];
        let (route, fields) = match input.method.as_str() {
            "get" => return self.client.tool(ONE.call(issue)).await,
            "get_comments" => (COMMENTS, COMMENT),
            "get_sub_issues" => (SUB_ISSUES, ISSUE),
            "get_labels" => (LABELS, LABEL_IN_A_LIST),
            other => return Err(format!("unsupported method: {other}")),
        };
        let call = route
            .call(issue)
            .query("page", input.page)
            .per_page(input.per_page)
            .cursor(input.cursor)
            .only(fields);
        self.client.tool(call).await
    }

    #[tool(
        name = "issue_write",
        description = "Create or update issue. What isn't given stays as it is",
        annotations(read_only_hint = false, destructive_hint = false)
    )]
    async fn issue_write(&self, Parameters(input): Parameters<IssueWriteInput>) -> ToolResult {
        let call = match (input.method.as_str(), input.issue_number) {
            ("create", _) if input.title.is_none() => {
                return Err("title is required for create".to_string())
            }
            ("create", _) => CREATE
                .call(&[&input.owner, &input.repo])
                .body(json!({"title": input.title, "body": input.body})),
            ("update", Some(number)) => UPDATE
                .call(&[&input.owner, &input.repo, &number])
                .body(json!({"title": input.title, "body": input.body, "state": input.state})),
            ("update", None) => return Err("issue_number is required for update".to_string()),
            (other, _) => return Err(format!("unsupported method: {other}")),
        };
        self.client.tool(call).await
    }

    #[tool(
        name = "add_issue_comment",
        description = "Add comment to issue",
        annotations(read_only_hint = false, destructive_hint = false)
    )]
    async fn add_issue_comment(
        &self,
        Parameters(input): Parameters<AddIssueCommentInput>,
    ) -> ToolResult {
        let call = ADD_COMMENT
            .call(&[&input.owner, &input.repo, &input.issue_number])
            .body(json!({"body": input.body}));
        self.client.tool(call).await
    }

    #[tool(
        name = "update_issue_comment",
        description = "Change the text of a comment on an issue or a pull request",
        annotations(read_only_hint = false, destructive_hint = true)
    )]
    async fn update_issue_comment(
        &self,
        Parameters(input): Parameters<UpdateIssueCommentInput>,
    ) -> ToolResult {
        let call = UPDATE_COMMENT
            .call(&[&input.owner, &input.repo, &input.comment_id])
            .body(json!({"body": input.body}));
        self.client.tool(call).await
    }

    #[tool(
        name = "label_write",
        description = "Add a label to an issue or a pull request, or remove it",
        annotations(read_only_hint = false, destructive_hint = false)
    )]
    async fn label_write(&self, Parameters(input): Parameters<LabelWriteInput>) -> ToolResult {
        let (owner, repo, number) = (&input.owner, &input.repo, &input.issue_number);
        let call = match input.method.as_str() {
            "add" => ADD_LABELS
                .call(&[owner, repo, number])
                .body(json!({"labels": [input.label]})),
            "remove" => REMOVE_LABEL.call(&[owner, repo, number, &input.label]),
            other => return Err(format!("unsupported method: {other}")),
        };
        self.client.tool(call).await
    }

    #[tool(
        name = "assignees_write",
        description = "Assign people to an issue or a pull request, or take them off",
        annotations(read_only_hint = false, destructive_hint = false)
    )]
    async fn assignees_write(
        &self,
        Parameters(input): Parameters<AssigneesWriteInput>,
    ) -> ToolResult {
        let route = match input.method.as_str() {
            "add" => ASSIGN,
            "remove" => UNASSIGN,
            other => return Err(format!("unsupported method: {other}")),
        };
        let call = route
            .call(&[&input.owner, &input.repo, &input.issue_number])
            .body(json!({"assignees": input.assignees}));
        self.client.tool(call).await
    }

    #[tool(
        name = "sub_issue_write",
        description = "Attach sub issue",
        annotations(read_only_hint = false, destructive_hint = false)
    )]
    async fn sub_issue_write(
        &self,
        Parameters(input): Parameters<SubIssueWriteInput>,
    ) -> ToolResult {
        let call = ADD_SUB_ISSUE
            .call(&[&input.owner, &input.repo, &input.issue_number])
            .body(json!({"sub_issue_id": input.sub_issue_id}));
        self.client.tool(call).await
    }
}
