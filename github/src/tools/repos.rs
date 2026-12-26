use crate::{
    pick::{CHECK_RUN, ISSUE},
    route::Call,
    server::GithubServer,
    tool::{ToolOutput, ToolResult},
};
use rmcp::{
    handler::server::wrapper::{Json, Parameters},
    tool, tool_router,
};
use serde::Deserialize;
use serde_json::json;

crate::routes! {
    ME = GET "/user";
    SEARCH_CODE = GET "/search/code";
    SEARCH_COMMITS = GET "/search/commits";
    SEARCH_ISSUES = GET "/search/issues";
    SEARCH_REPOSITORIES = GET "/search/repositories";
    SEARCH_USERS = GET "/search/users";
    BRANCHES = GET "/repos/{}/{}/branches";
    TAGS = GET "/repos/{}/{}/tags";
    COMMITS = GET "/repos/{}/{}/commits";
    RELEASES = GET "/repos/{}/{}/releases";
    COMMIT = GET "/repos/{}/{}/commits/{}";
    LATEST_RELEASE = GET "/repos/{}/{}/releases/latest";
    RELEASE_BY_TAG = GET "/repos/{}/{}/releases/tags/{}";
    TAG = GET "/repos/{}/{}/git/ref/tags/{*}";
    BRANCH = GET "/repos/{}/{}/branches/{}";
    RULES = GET "/repos/{}/{}/rules/branches/{}";
    COMPARE = GET "/repos/{}/{}/compare/{}";
    TREE = GET "/repos/{}/{}/git/trees/{}";
    CHECK_RUNS = GET "/repos/{}/{}/commits/{}/check-runs";
    ANNOTATIONS = GET "/repos/{}/{}/check-runs/{}/annotations";
    ALERTS = GET "/repos/{}/{}/code-scanning/alerts";
    LABEL = GET "/repos/{}/{}/labels/{}";
    ADVISORIES = GET "/repos/{}/{}/security-advisories";
    ADVISORY = GET "/repos/{}/{}/security-advisories/{}";
}

/// What each list says of its members. Their reads have the rest, or `git` has.
pub const BRANCH_IN_A_LIST: &[&str] = &["name", "commit.sha", "protected"];
pub const TAG_IN_A_LIST: &[&str] = &["name", "commit.sha"];
pub const COMMIT_IN_A_LIST: &[&str] = &[
    "sha",
    "commit.message",
    "commit.author.name",
    "commit.author.date",
    "commit.committer.date",
    "author.login",
    "committer.login",
    "parents.sha",
    "repository.full_name",
];
pub const RELEASE_IN_A_LIST: &[&str] = &[
    "id",
    "tag_name",
    "name",
    "draft",
    "prerelease",
    "target_commitish",
    "created_at",
    "published_at",
    "author.login",
    "assets.name",
    "assets.size",
];
/// Nothing reads one alone, so where it was found and what was said of it stay whole.
pub const ALERT_IN_A_LIST: &[&str] = &[
    "number",
    "state",
    "created_at",
    "updated_at",
    "fixed_at",
    "dismissed_at",
    "dismissed_reason",
    "dismissed_comment",
    "rule.id",
    "rule.severity",
    "rule.security_severity_level",
    "rule.description",
    "tool.name",
    "most_recent_instance.ref",
    "most_recent_instance.commit_sha",
    "most_recent_instance.state",
    "most_recent_instance.message",
    "most_recent_instance.location",
    "html_url",
];
pub const FOUND_CODE: &[&str] = &["name", "path", "sha", "repository.full_name"];
pub const FOUND_REPOSITORY: &[&str] = &[
    "full_name",
    "description",
    "private",
    "fork",
    "archived",
    "default_branch",
    "language",
    "stargazers_count",
    "pushed_at",
];
pub const FOUND_USER: &[&str] = &["login", "id", "type"];

/// What a list says of an advisory.
pub const ADVISORY_IN_A_LIST: &[&str] = &[
    "ghsa_id",
    "cve_id",
    "summary",
    "severity",
    "state",
    "created_at",
    "updated_at",
    "published_at",
];
/// And what is said of one alone.
pub const ADVISORY_ALONE: &[&str] = &[
    "ghsa_id",
    "cve_id",
    "summary",
    "severity",
    "state",
    "created_at",
    "updated_at",
    "published_at",
    "closed_at",
    "withdrawn_at",
    "description",
    "vulnerabilities.package.ecosystem",
    "vulnerabilities.package.name",
    "vulnerabilities.vulnerable_version_range",
    "vulnerabilities.patched_versions",
    "vulnerabilities.vulnerable_functions",
    "cvss.vector_string",
    "cvss.score",
    "cvss_severities",
    "cwes.cwe_id",
    "cwes.name",
    "credits.login",
    "credits.type",
];

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct GetBranchInput {
    owner: String,
    repo: String,
    branch: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct CompareInput {
    owner: String,
    repo: String,
    /// A branch, tag or commit, or another fork's as `USER:BRANCH`
    base: String,
    head: String,
    per_page: Option<u8>,
    /// What an earlier page gave as its cursor, for the next one
    cursor: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct GetTreeInput {
    owner: String,
    repo: String,
    /// A branch, tag, commit or tree
    r#ref: String,
    /// With what is in its directories, and in theirs
    recursive: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ListCheckRunsInput {
    owner: String,
    repo: String,
    /// A branch, tag or commit
    r#ref: String,
    check_name: Option<String>,
    /// `queued`, `in_progress` or `completed`
    status: Option<String>,
    /// `latest` (if nothing is said) or `all`
    filter: Option<String>,
    per_page: Option<u8>,
    /// What an earlier page gave as its cursor, for the next one
    cursor: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ListCheckAnnotationsInput {
    owner: String,
    repo: String,
    check_run_id: u64,
    per_page: Option<u8>,
    /// What an earlier page gave as its cursor, for the next one
    cursor: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ListCodeScanningAlertsInput {
    owner: String,
    repo: String,
    /// Only this pull request's
    pull_number: Option<u64>,
    /// `open`, `closed`, `dismissed` or `fixed`
    state: Option<String>,
    /// Such as `CodeQL` or `zizmor`
    tool_name: Option<String>,
    per_page: Option<u8>,
    /// What an earlier page gave as its cursor, for the next one
    cursor: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ListSecurityAdvisoriesInput {
    owner: String,
    repo: String,
    /// `triage`, `draft`, `published` or `closed`: all of them, if nothing is said
    state: Option<String>,
    /// `created` (if nothing is said), `updated` or `published`
    sort: Option<String>,
    /// `desc` (if nothing is said) or `asc`
    direction: Option<String>,
    per_page: Option<u8>,
    /// What an earlier page gave as its cursor, for the next one
    cursor: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct GetSecurityAdvisoryInput {
    owner: String,
    repo: String,
    /// As `GHSA-xxxx-xxxx-xxxx`
    ghsa_id: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct SearchInput {
    query: String,
    per_page: Option<u8>,
    page: Option<u16>,
    sort: Option<String>,
    order: Option<String>,
    /// What an earlier page gave as its cursor, for the next one
    cursor: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ListInput {
    owner: String,
    repo: String,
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
struct CommitInput {
    owner: String,
    repo: String,
    /// A commit, or a branch's or tag's name
    sha: String,
    page: Option<u16>,
    per_page: Option<u8>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct TagInput {
    owner: String,
    repo: String,
    tag: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct LabelInput {
    owner: String,
    repo: String,
    name: String,
}

/// A search has what it found in `items`.
fn search(call: Call, input: SearchInput, fields: &'static [&'static str]) -> Call {
    call.only_of("items", fields)
        .query("q", Some(input.query))
        .per_page(input.per_page)
        .query("page", input.page)
        .query("sort", input.sort)
        .query("order", input.order)
        .cursor(input.cursor)
}

fn list(call: Call, input: ListInput, fields: &'static [&'static str]) -> Call {
    call.only(fields)
        .per_page(input.per_page)
        .cursor(input.cursor)
}

#[tool_router(router = repos_router, vis = "pub")]
impl GithubServer {
    #[tool(
        name = "get_me",
        description = "Get the authenticated user, and its token's scopes: null if GitHub names none, as for a fine-grained token",
        annotations(read_only_hint = true)
    )]
    async fn get_me(&self) -> ToolResult {
        let me = self.client.send(ME.call(&[])).await;
        let mut me = me.map_err(|e| e.to_string())?;
        if let Some(user) = me.body.as_object_mut() {
            user.insert("token_scopes".to_string(), json!(me.scopes));
        }
        Ok(Json(ToolOutput {
            data: me.body,
            cursor: me.cursor,
            calls_left: me.calls_left,
        }))
    }

    #[tool(
        name = "search_code",
        description = "Search code: the files that have it, and their repositories",
        annotations(read_only_hint = true)
    )]
    async fn search_code(&self, Parameters(input): Parameters<SearchInput>) -> ToolResult {
        self.client
            .tool(search(SEARCH_CODE.call(&[]), input, FOUND_CODE))
            .await
    }

    #[tool(
        name = "search_commits",
        description = "Search commits: of each its message, authors, dates and repository",
        annotations(read_only_hint = true)
    )]
    async fn search_commits(&self, Parameters(input): Parameters<SearchInput>) -> ToolResult {
        self.client
            .tool(search(SEARCH_COMMITS.call(&[]), input, COMMIT_IN_A_LIST))
            .await
    }

    #[tool(
        name = "search_issues",
        description = "Search issues: of each its number, title, state, author, labels and dates. `issue_read` has the rest",
        annotations(read_only_hint = true)
    )]
    async fn search_issues(&self, Parameters(input): Parameters<SearchInput>) -> ToolResult {
        self.client
            .tool(search(SEARCH_ISSUES.call(&[]), input, ISSUE))
            .await
    }

    #[tool(
        name = "search_pull_requests",
        description = "Search pull requests: of each its number, title, state, author, labels and dates. `pull_request_read` has the rest",
        annotations(read_only_hint = true)
    )]
    async fn search_pull_requests(
        &self,
        Parameters(mut input): Parameters<SearchInput>,
    ) -> ToolResult {
        input.query.push_str(" is:pr");
        self.client
            .tool(search(SEARCH_ISSUES.call(&[]), input, ISSUE))
            .await
    }

    #[tool(
        name = "search_repositories",
        description = "Search repositories: of each its name, description, default branch and what kind it is",
        annotations(read_only_hint = true)
    )]
    async fn search_repositories(&self, Parameters(input): Parameters<SearchInput>) -> ToolResult {
        self.client
            .tool(search(
                SEARCH_REPOSITORIES.call(&[]),
                input,
                FOUND_REPOSITORY,
            ))
            .await
    }

    #[tool(
        name = "search_users",
        description = "Search users: their logins",
        annotations(read_only_hint = true)
    )]
    async fn search_users(&self, Parameters(input): Parameters<SearchInput>) -> ToolResult {
        self.client
            .tool(search(SEARCH_USERS.call(&[]), input, FOUND_USER))
            .await
    }

    #[tool(
        name = "list_branches",
        description = "List branches, with their commits",
        annotations(read_only_hint = true)
    )]
    async fn list_branches(&self, Parameters(input): Parameters<ListInput>) -> ToolResult {
        let call = BRANCHES.call(&[&input.owner, &input.repo]);
        self.client.tool(list(call, input, BRANCH_IN_A_LIST)).await
    }

    #[tool(
        name = "list_tags",
        description = "List tags, with their commits",
        annotations(read_only_hint = true)
    )]
    async fn list_tags(&self, Parameters(input): Parameters<ListInput>) -> ToolResult {
        let call = TAGS.call(&[&input.owner, &input.repo]);
        self.client.tool(list(call, input, TAG_IN_A_LIST)).await
    }

    #[tool(
        name = "list_commits",
        description = "List commits: of each its message, authors, dates and parents. `get_commit` has what it changed",
        annotations(read_only_hint = true)
    )]
    async fn list_commits(&self, Parameters(input): Parameters<ListInput>) -> ToolResult {
        let call = COMMITS.call(&[&input.owner, &input.repo]);
        self.client.tool(list(call, input, COMMIT_IN_A_LIST)).await
    }

    #[tool(
        name = "list_releases",
        description = "List releases: of each its tag, name, dates and files' names. `get_release_by_tag` has its text",
        annotations(read_only_hint = true)
    )]
    async fn list_releases(&self, Parameters(input): Parameters<ListInput>) -> ToolResult {
        let call = RELEASES.call(&[&input.owner, &input.repo]);
        self.client.tool(list(call, input, RELEASE_IN_A_LIST)).await
    }

    #[tool(
        name = "get_commit",
        description = "Get commit",
        annotations(read_only_hint = true)
    )]
    async fn get_commit(&self, Parameters(input): Parameters<CommitInput>) -> ToolResult {
        let call = COMMIT
            .call(&[&input.owner, &input.repo, &input.sha])
            .query("page", input.page)
            .per_page(input.per_page);
        self.client.tool(call).await
    }

    #[tool(
        name = "get_latest_release",
        description = "Get latest release",
        annotations(read_only_hint = true)
    )]
    async fn get_latest_release(&self, Parameters(input): Parameters<RepoInput>) -> ToolResult {
        self.client
            .tool(LATEST_RELEASE.call(&[&input.owner, &input.repo]))
            .await
    }

    #[tool(
        name = "get_release_by_tag",
        description = "Get release by tag",
        annotations(read_only_hint = true)
    )]
    async fn get_release_by_tag(&self, Parameters(input): Parameters<TagInput>) -> ToolResult {
        self.client
            .tool(RELEASE_BY_TAG.call(&[&input.owner, &input.repo, &input.tag]))
            .await
    }

    #[tool(
        name = "get_tag",
        description = "Get tag",
        annotations(read_only_hint = true)
    )]
    async fn get_tag(&self, Parameters(input): Parameters<TagInput>) -> ToolResult {
        self.client
            .tool(TAG.call(&[&input.owner, &input.repo, &input.tag]))
            .await
    }

    #[tool(
        name = "get_branch",
        description = "Get a branch: its commit, and the checks that it wants, if it is protected",
        annotations(read_only_hint = true)
    )]
    async fn get_branch(&self, Parameters(input): Parameters<GetBranchInput>) -> ToolResult {
        let call = BRANCH.call(&[&input.owner, &input.repo, &input.branch]);
        self.client.tool(call).await
    }

    #[tool(
        name = "list_branch_rules",
        description = "List the rules that the repository's rulesets have for a branch",
        annotations(read_only_hint = true)
    )]
    async fn list_branch_rules(&self, Parameters(input): Parameters<GetBranchInput>) -> ToolResult {
        let call = RULES.call(&[&input.owner, &input.repo, &input.branch]);
        self.client.tool(call).await
    }

    #[tool(
        name = "compare_commits",
        description = "Compare two commits: what the second has that the first hasn't, with the diff",
        annotations(read_only_hint = true)
    )]
    async fn compare_commits(&self, Parameters(input): Parameters<CompareInput>) -> ToolResult {
        let both = format!("{}...{}", input.base, input.head);
        let call = COMPARE
            .call(&[&input.owner, &input.repo, &both])
            .per_page(input.per_page)
            .cursor(input.cursor);
        self.client.tool(call).await
    }

    #[tool(
        name = "get_tree",
        description = "List the files at a commit",
        annotations(read_only_hint = true)
    )]
    async fn get_tree(&self, Parameters(input): Parameters<GetTreeInput>) -> ToolResult {
        // GitHub takes any value, `0` and `false` too, for yes.
        let recursive = input.recursive.unwrap_or(false).then_some(1);
        let call = TREE
            .call(&[&input.owner, &input.repo, &input.r#ref])
            .query("recursive", recursive);
        self.client.tool(call).await
    }

    #[tool(
        name = "list_check_runs",
        description = "List a commit's check runs: how each ended and what it wrote. `external_id` can lead to the CI run",
        annotations(read_only_hint = true)
    )]
    async fn list_check_runs(
        &self,
        Parameters(input): Parameters<ListCheckRunsInput>,
    ) -> ToolResult {
        let call = CHECK_RUNS
            .call(&[&input.owner, &input.repo, &input.r#ref])
            .per_page(input.per_page)
            .query("check_name", input.check_name)
            .query("status", input.status)
            .query("filter", input.filter)
            .cursor(input.cursor)
            .only_of("check_runs", CHECK_RUN);
        self.client.tool(call).await
    }

    #[tool(
        name = "list_check_annotations",
        description = "List a check run's annotations",
        annotations(read_only_hint = true)
    )]
    async fn list_check_annotations(
        &self,
        Parameters(input): Parameters<ListCheckAnnotationsInput>,
    ) -> ToolResult {
        let call = ANNOTATIONS
            .call(&[&input.owner, &input.repo, &input.check_run_id])
            .per_page(input.per_page)
            .cursor(input.cursor);
        self.client.tool(call).await
    }

    #[tool(
        name = "list_code_scanning_alerts",
        description = "List what code scanning found in a repository or a pull request",
        annotations(read_only_hint = true)
    )]
    async fn list_code_scanning_alerts(
        &self,
        Parameters(input): Parameters<ListCodeScanningAlertsInput>,
    ) -> ToolResult {
        let call = ALERTS
            .call(&[&input.owner, &input.repo])
            .per_page(input.per_page)
            .query("pr", input.pull_number)
            .query("state", input.state)
            .query("tool_name", input.tool_name)
            .cursor(input.cursor)
            .only(ALERT_IN_A_LIST);
        self.client.tool(call).await
    }

    #[tool(
        name = "get_label",
        description = "Get label",
        annotations(read_only_hint = true)
    )]
    async fn get_label(&self, Parameters(input): Parameters<LabelInput>) -> ToolResult {
        self.client
            .tool(LABEL.call(&[&input.owner, &input.repo, &input.name]))
            .await
    }

    #[tool(
        name = "list_security_advisories",
        description = "List a repository's security advisories: each one's ids, summary, severity, state and dates. A draft isn't public, nor is one in triage or closed unpublished, even in a public repository: don't put what this answers anywhere public",
        annotations(read_only_hint = true)
    )]
    async fn list_security_advisories(
        &self,
        Parameters(input): Parameters<ListSecurityAdvisoriesInput>,
    ) -> ToolResult {
        let call = ADVISORIES
            .call(&[&input.owner, &input.repo])
            .per_page(input.per_page)
            .query("state", input.state)
            .query("sort", input.sort)
            .query("direction", input.direction)
            .cursor(input.cursor)
            .only(ADVISORY_IN_A_LIST);
        self.client.tool(call).await
    }

    #[tool(
        name = "get_security_advisory",
        description = "Get one of a repository's security advisories: what the list says of it, and its description, packages and versions, CVSS, CWEs and credits. One that isn't published isn't public, even in a public repository: don't put what this answers anywhere public",
        annotations(read_only_hint = true)
    )]
    async fn get_security_advisory(
        &self,
        Parameters(input): Parameters<GetSecurityAdvisoryInput>,
    ) -> ToolResult {
        let call = ADVISORY
            .call(&[&input.owner, &input.repo, &input.ghsa_id])
            .only(ADVISORY_ALONE);
        self.client.tool(call).await
    }
}
