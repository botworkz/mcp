use std::collections::BTreeSet;

use crate::{
    route::Call,
    server::GithubServer,
    tool::{ToolOutput, ToolResult},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use rmcp::{
    handler::server::wrapper::{Json, Parameters},
    tool, tool_router,
};
use serde::Deserialize;
use serde_json::{json, Value};

crate::routes! {
    ROOT = GET "/repos/{}/{}/contents";
    FILE = GET "/repos/{}/{}/contents/{*}";
    WRITE_FILE = PUT "/repos/{}/{}/contents/{*}";
    DELETE_FILE = DELETE "/repos/{}/{}/contents/{*}";
    REPO = GET "/repos/{}/{}";
    BRANCH = GET "/repos/{}/{}/git/ref/heads/{*}";
    CREATE_REF = POST "/repos/{}/{}/git/refs";
    MOVE_BRANCH = PATCH "/repos/{}/{}/git/refs/heads/{*}";
    COMMIT = GET "/repos/{}/{}/git/commits/{}";
    TREE = GET "/repos/{}/{}/git/trees/{}";
    CREATE_TREE = POST "/repos/{}/{}/git/trees";
    CREATE_COMMIT = POST "/repos/{}/{}/git/commits";
}

/// A file, or each entry of a directory. Not `download_url`: for a private repository it has a
/// token in it, with which whoever has the address can fetch the file.
const FILE_OR_ENTRY: &[&str] = &[
    "type",
    "name",
    "path",
    "sha",
    "size",
    "encoding",
    "content",
    "target",
    "submodule_git_url",
    "html_url",
];
/// What a write made, without that address too.
const WRITTEN: &[&str] = &[
    "content.path",
    "content.sha",
    "content.size",
    "content.html_url",
    "commit.sha",
    "commit.message",
    "commit.html_url",
];

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct GetFileContentsInput {
    owner: String,
    repo: String,
    /// A file or a directory. Without it, the root
    path: Option<String>,
    /// A branch, tag or commit. Without it, the default branch
    r#ref: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct CreateOrUpdateFileInput {
    owner: String,
    repo: String,
    path: String,
    message: String,
    /// The file's text, or its bytes if `encoding` is `base64`
    content: String,
    /// `utf-8`, or `base64` for content that is encoded already
    encoding: Option<String>,
    /// The blob that is replaced, for a file that exists
    sha: Option<String>,
    branch: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct DeleteFileInput {
    owner: String,
    repo: String,
    path: String,
    message: String,
    sha: String,
    branch: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct FileChange {
    path: String,
    content: String,
    /// Whether the file can be run. Without it, as the file is now, and no for a new one
    executable: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct PushFilesInput {
    owner: String,
    repo: String,
    /// A branch that exists
    branch: String,
    message: String,
    files: Vec<FileChange>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct CreateBranchInput {
    owner: String,
    repo: String,
    branch: String,
    /// Without it, the default branch
    from_branch: Option<String>,
}

/// A field that GitHub's answer has to have, by its JSON pointer.
fn text(answer: &Value, pointer: &str) -> Result<String, String> {
    answer
        .pointer(pointer)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("GitHub's answer has no {pointer}"))
}

/// A file comes as base64: as text, if it is that.
fn decode(file: &mut Value) {
    if file["encoding"] != "base64" {
        return;
    }
    let packed: String = file["content"]
        .as_str()
        .unwrap_or_default()
        .split_whitespace()
        .collect();
    if let Some(text) = STANDARD
        .decode(packed)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
    {
        file["content"] = Value::String(text);
        file["encoding"] = Value::String("utf-8".to_string());
    }
}

impl GithubServer {
    async fn send(&self, call: Call) -> Result<Value, String> {
        let out = self.client.send(call).await.map_err(|e| e.to_string())?;
        Ok(out.body)
    }

    /// The commit that a branch is at.
    async fn head(&self, owner: &str, repo: &str, branch: &str) -> Result<String, String> {
        let head = self.send(BRANCH.call(&[&owner, &repo, &branch])).await?;
        text(&head, "/object/sha")
    }

    /// The files of a tree that can be run.
    async fn executables(
        &self,
        owner: &str,
        repo: &str,
        tree: &str,
    ) -> Result<BTreeSet<String>, String> {
        let call = TREE
            .call(&[&owner, &repo, &tree])
            .query("recursive", Some(1));
        let tree = self.send(call).await?;
        if tree["truncated"] == true {
            return Err("too many files to see which can be run: say `executable` for each".into());
        }
        let files = tree["tree"]
            .as_array()
            .ok_or("GitHub's answer has no tree")?;
        Ok(files
            .iter()
            .filter(|file| file["mode"] == "100755")
            .filter_map(|file| file["path"].as_str().map(str::to_string))
            .collect())
    }
}

#[tool_router(router = contents_router, vis = "pub")]
impl GithubServer {
    #[tool(
        name = "get_file_contents",
        description = "Get repository file contents, as text if it is that. Over 1 MB they are left out, with `none` as the encoding: use git",
        annotations(read_only_hint = true)
    )]
    async fn get_file_contents(
        &self,
        Parameters(input): Parameters<GetFileContentsInput>,
    ) -> ToolResult {
        // The repository's root has no path, or `/`.
        let path = input.path.unwrap_or_default();
        let call = match path.trim_matches('/') {
            "" => ROOT.call(&[&input.owner, &input.repo]),
            path => FILE.call(&[&input.owner, &input.repo, &path]),
        };
        let call = call.query("ref", input.r#ref).only(FILE_OR_ENTRY);
        let mut found = self.send(call).await?;
        if found.is_object() {
            decode(&mut found);
        }
        Ok(Json(ToolOutput::from(found)))
    }

    #[tool(
        name = "create_or_update_file",
        description = "Create or update a repository file",
        annotations(read_only_hint = false, destructive_hint = false)
    )]
    async fn create_or_update_file(
        &self,
        Parameters(input): Parameters<CreateOrUpdateFileInput>,
    ) -> ToolResult {
        let content = match input.encoding.as_deref() {
            None | Some("utf-8") => STANDARD.encode(input.content),
            Some("base64") => input.content,
            Some(other) => return Err(format!("unsupported encoding: {other}")),
        };
        let call = WRITE_FILE
            .call(&[&input.owner, &input.repo, &input.path])
            .only(WRITTEN)
            .body(json!({
                "message": input.message,
                "content": content,
                "sha": input.sha,
                "branch": input.branch,
            }));
        self.client.tool(call).await
    }

    #[tool(
        name = "delete_file",
        description = "Delete a repository file",
        annotations(read_only_hint = false, destructive_hint = true)
    )]
    async fn delete_file(&self, Parameters(input): Parameters<DeleteFileInput>) -> ToolResult {
        let call = DELETE_FILE
            .call(&[&input.owner, &input.repo, &input.path])
            .only(WRITTEN)
            .body(json!({
                "message": input.message,
                "sha": input.sha,
                "branch": input.branch,
            }));
        self.client.tool(call).await
    }

    #[tool(
        name = "push_files",
        description = "Commit several files to a branch at once",
        annotations(read_only_hint = false, destructive_hint = false)
    )]
    async fn push_files(&self, Parameters(input): Parameters<PushFilesInput>) -> ToolResult {
        let (owner, repo) = (&input.owner, &input.repo);
        let head = self.head(owner, repo, &input.branch).await?;
        let commit = self.send(COMMIT.call(&[owner, repo, &head])).await?;
        let base = text(&commit, "/tree/sha")?;
        let runs = if input.files.iter().any(|file| file.executable.is_none()) {
            self.executables(owner, repo, &base).await?
        } else {
            BTreeSet::new()
        };
        let files: Vec<Value> = input
            .files
            .into_iter()
            .map(|file| {
                let executable = file.executable.unwrap_or_else(|| runs.contains(&file.path));
                json!({
                    "path": file.path,
                    "mode": if executable { "100755" } else { "100644" },
                    "type": "blob",
                    "content": file.content,
                })
            })
            .collect();
        let tree = CREATE_TREE
            .call(&[owner, repo])
            .body(json!({"base_tree": base, "tree": files}));
        let tree = self.send(tree).await?;
        let commit = CREATE_COMMIT.call(&[owner, repo]).body(json!({
            "message": input.message,
            "tree": text(&tree, "/sha")?,
            "parents": [head],
        }));
        let commit = self.send(commit).await?;
        // Not forced: if the branch has moved since, GitHub refuses, and nothing is lost.
        let call = MOVE_BRANCH
            .call(&[owner, repo, &input.branch])
            .body(json!({"sha": text(&commit, "/sha")?, "force": false}));
        self.client.tool(call).await
    }

    #[tool(
        name = "create_branch",
        description = "Create a repository branch",
        annotations(read_only_hint = false, destructive_hint = false)
    )]
    async fn create_branch(&self, Parameters(input): Parameters<CreateBranchInput>) -> ToolResult {
        let (owner, repo) = (&input.owner, &input.repo);
        let from = match input.from_branch {
            Some(from) => from,
            None => text(
                &self.send(REPO.call(&[owner, repo])).await?,
                "/default_branch",
            )?,
        };
        let sha = self.head(owner, repo, &from).await?;
        let call = CREATE_REF
            .call(&[owner, repo])
            .body(json!({"ref": format!("refs/heads/{}", input.branch), "sha": sha}));
        self.client.tool(call).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_text_and_leaves_the_rest() {
        let mut file = json!({"encoding": "base64", "content": "aMOp\nCg==\n"});
        decode(&mut file);
        assert_eq!(file, json!({"encoding": "utf-8", "content": "hé\n"}));
        for (encoding, content) in [("base64", "/w=="), ("none", "")] {
            let mut file = json!({"encoding": encoding, "content": content});
            let before = file.clone();
            decode(&mut file);
            assert_eq!(file, before);
        }
    }
}
