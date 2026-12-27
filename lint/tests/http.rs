//! The server as a caller sees it.

use botwork_mcp_lint::{router, Config, Directory, LintServer, Service};
use reqwest::blocking::{Client, Response};

fn ask(url: &str, host: Option<&str>, body: &str) -> Response {
    let mut request = Client::new()
        .post(url)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream");
    if let Some(host) = host {
        request = request.header("host", host);
    }
    request.body(body.to_string()).send().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn it_has_one_tool_which_answers_by_a_name_that_it_knows() {
    let data = tempfile::tempdir().unwrap();
    let data = data.path().join("data");
    let store = Box::new(Directory::new(data.join("store")).unwrap());
    let service = Service::new(Config::read("{}").unwrap(), data, store).unwrap();
    let app = router(LintServer::new(service), "lint.example, ");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    tokio::task::spawn_blocking(move || {
        let list = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#;
        let said = ask(&url, None, list).text().unwrap();
        assert_eq!(said.matches(r#""inputSchema""#).count(), 1, "{said}");
        assert!(said.contains(r#""name":"lint""#), "{said}");
        assert_eq!(ask(&url, Some("lint.example"), list).status(), 200);
        assert_eq!(ask(&url, Some("evil.example"), list).status(), 403);

        let call = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"lint","arguments":{"hash":"0000000000000000000000000000000000000000"}}}"#;
        let said = ask(&url, None, call).text().unwrap();
        assert!(said.contains("the server has no repository to lint"), "{said}");
        assert!(said.contains(r#""isError":true"#), "{said}");
    })
    .await
    .unwrap();
}
