use crate::support::*;
use botwork_mcp_github::tools::contents::ROUTES;
use botwork_mcp_github::GithubServer;
use serde_json::{json, Value};

#[tokio::test]
async fn every_tool_makes_calls_that_github_has() {
    let samples = [
        ("get_file_contents", with(json!({"ref": "main"}))),
        ("get_file_contents", with(json!({"path": "docs/a.md"}))),
        (
            "create_or_update_file",
            with(json!({"path": "a", "message": "m", "content": "c", "sha": "s", "branch": "b"})),
        ),
        (
            "delete_file",
            with(json!({"path": "a", "message": "m", "sha": "s", "branch": "b"})),
        ),
        (
            "push_files",
            with(json!({"branch": "b", "message": "m", "files": [{"path": "a", "content": "c"}]})),
        ),
        ("create_branch", with(json!({"branch": "b"}))),
        (
            "create_branch",
            with(json!({"branch": "b", "from_branch": "feature/x"})),
        ),
    ];
    makes_only_calls_that_github_has(GithubServer::contents_router(), ROUTES, &samples).await;
}

/// A merge needs only the write on contents that this server's token has, so a file's
/// path must not lead there.
#[tokio::test]
async fn a_files_path_cannot_reach_another_call() {
    let github = Github::with().await;
    for path in [
        "../pulls/5/merge",
        "a/../../pulls/5/merge",
        "..\n/pulls/5/merge",
    ] {
        let write = with(json!({"path": path, "message": "m", "content": "x"}));
        let error = github.tool("create_or_update_file", write).await;
        assert!(error.expect_err(path).contains("bad input"));
    }
    assert!(github.asked().await.is_empty());
    github.stop().await;
}

#[tokio::test]
async fn takes_a_files_text_as_it_is() {
    let github = Github::with().await;
    for (content, encoding) in [("hé", "utf-8"), ("aMOp", "base64")] {
        let write = json!({"path": "a", "message": "m", "content": content, "encoding": encoding});
        github
            .tool("create_or_update_file", with(write))
            .await
            .expect("written");
        assert_eq!(github.asked().await[0].1["content"], "aMOp");
    }
    github.stop().await;
}

/// For a private repository GitHub puts a token in `download_url`.
#[tokio::test]
async fn no_answer_has_the_address_to_download_a_file() {
    let github = Github::with().await;
    let file = json!({
        "type": "file",
        "path": "a",
        "sha": "s",
        "encoding": "base64",
        "content": "aMOp",
        "download_url": "https://raw.githubusercontent.com/o/r/main/a?token=SECRET",
        "_links": {"self": "x"},
    });
    let write = with(json!({"path": "a", "message": "m", "content": "c", "sha": "s"}));
    let delete = with(json!({"path": "a", "message": "m", "sha": "s"}));
    let read = with(json!({"path": "a"}));
    let written = json!({"content": file, "commit": {"sha": "c", "verification": {}}});
    let deleted = json!({"content": null, "commit": {"sha": "c"}});
    let short =
        json!({"type": "file", "path": "a", "sha": "s", "encoding": "utf-8", "content": "hé"});
    let mut entry = short.clone();
    entry["encoding"] = json!("base64");
    entry["content"] = json!("aMOp");
    for (tool, input, answer, given) in [
        ("get_file_contents", &read, file.clone(), short),
        ("get_file_contents", &read, json!([file]), json!([entry])),
        (
            "create_or_update_file",
            &write,
            written,
            json!({"content": {"path": "a", "sha": "s"}, "commit": {"sha": "c"}}),
        ),
        ("delete_file", &delete, deleted.clone(), deleted),
    ] {
        github.answers(wiremock::ResponseTemplate::new(200).set_body_json(answer));
        let got = github.tool(tool, input.clone()).await.expect(tool);
        assert_eq!(got["data"], given, "{tool}");
        assert!(!got.to_string().contains("SECRET"));
    }
    github.stop().await;
}

#[tokio::test]
async fn pushes_files_on_top_of_the_branch() {
    let github = Github::with().await;
    let push = with(json!({
        "branch": "b",
        "message": "m",
        "files": [{"path": "a", "content": "c"}, {"path": "run", "content": "r"}, {"path": "new", "content": "n", "executable": true}],
    }));
    github.tool("push_files", push).await.expect("pushed");
    let file = |path, mode, content| json!({"path": path, "mode": mode, "type": "blob", "content": content});
    assert_eq!(
        github.asked().await,
        [
            ("GET /repos/o/r/git/ref/heads/b".to_string(), Value::Null),
            ("GET /repos/o/r/git/commits/at".to_string(), Value::Null),
            (
                "GET /repos/o/r/git/trees/tree?recursive=1".to_string(),
                Value::Null
            ),
            (
                "POST /repos/o/r/git/trees".to_string(),
                json!({"base_tree": "tree", "tree": [file("a", "100644", "c"), file("run", "100755", "r"), file("new", "100755", "n")]}),
            ),
            (
                "POST /repos/o/r/git/commits".to_string(),
                json!({"message": "m", "tree": "made", "parents": ["at"]}),
            ),
            (
                "PATCH /repos/o/r/git/refs/heads/b".to_string(),
                json!({"sha": "made", "force": false}),
            ),
        ]
    );
    github.stop().await;
}

#[tokio::test]
async fn nobody_changes_files_on_a_shared_server() {
    let on = [("get_file_contents", with(json!({"path": "docs/a.md"})))];
    let off = [
        (
            "create_or_update_file",
            with(json!({"path": "a", "message": "m", "content": "c"})),
        ),
        (
            "delete_file",
            with(json!({"path": "a", "message": "m", "sha": "s"})),
        ),
        (
            "push_files",
            with(json!({"branch": "b", "message": "m", "files": [{"path": "a", "content": "c"}]})),
        ),
        ("create_branch", with(json!({"branch": "b"}))),
    ];
    shares(ROUTES, &on, &off).await;
}
