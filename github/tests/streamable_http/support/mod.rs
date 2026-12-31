//! What the tests of each part of the tools share.
//!
//! `Github` is a stand-in that knows GitHub's own description of its API, by
//! github-api.txt: it answers a call that isn't there, or that lacks or has a name too
//! many, with 404 or 422, as a mock would not. So a test that passes has made calls that
//! GitHub has. What a value may be, and what an answer has in it, it doesn't know.

use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex as StdMutex},
};

use botwork_mcp_github::{
    caller::settled, init_logging, masks::TOOLS, route::Route, serve_with_listener, GithubServer,
};
use rmcp::handler::server::router::tool::ToolRouter;
use serde_json::{json, Value};
use tokio::{net::TcpListener, task::JoinHandle};
use tokio_util::sync::CancellationToken;
use wiremock::{matchers::any, Mock, MockServer, Request, Respond, ResponseTemplate};

const DESCRIPTION: &str = include_str!("github-api.txt");
pub const TOKEN: &str = "test-token";
/// Where the stand-in has an artifact. Nothing is there.
pub const STORAGE: &str = "http://127.0.0.1:1/zip?sig=s";

/// A server by these variables alone.
pub fn server(vars: &[(&str, &str)]) -> anyhow::Result<GithubServer> {
    GithubServer::from_vars(|name| {
        let set = vars.iter().find(|(n, _)| *n == name);
        set.map(|(_, value)| value.to_string())
    })
}

/// A call as github-api.txt has it.
struct Described {
    method: &'static str,
    path: Vec<&'static str>,
    query: Vec<&'static str>,
    body: Vec<&'static str>,
}

fn described() -> Vec<Described> {
    let names = |s: &'static str| s.split(',').filter(|n| *n != "-").collect();
    let mut all: Vec<_> = DESCRIPTION
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| {
            let [method, path, query, body] = line
                .split(' ')
                .collect::<Vec<_>>()
                .try_into()
                .expect("a line of four");
            Described {
                method,
                path: path.trim_start_matches('/').split('/').collect(),
                query: names(query),
                body: names(body),
            }
        })
        .collect();
    // Not in the description of REST: its own page says that the path may be left out,
    // for the root, and GraphQL is another API.
    all.push(Described {
        method: "GET",
        path: vec!["repos", "{}", "{}", "contents"],
        query: vec!["ref"],
        body: vec![],
    });
    all.push(Described {
        method: "POST",
        path: vec!["graphql"],
        query: vec![],
        body: vec!["query!", "variables"],
    });
    all
}

/// Whether a path is a described one. The last placeholder of `contents/{}` and
/// `git/ref/{}` takes several segments.
fn same_path(described: &[&str], path: &[&str]) -> bool {
    let several = matches!(
        described,
        [.., "contents", "{}"] | [.., "git", "ref" | "refs", "{}"]
    );
    (described.len() == path.len() || several && path.len() > described.len())
        && described
            .iter()
            .zip(path)
            .all(|(d, p)| *d == "{}" || d == p)
}

/// The names that are given but not described, or required but not given.
fn wrong_names(described: &[&str], given: &BTreeSet<String>) -> Vec<String> {
    let name = |d: &str| d.trim_end_matches('!').to_string();
    let known: BTreeSet<_> = described.iter().map(|d| name(d)).collect();
    let missing = described
        .iter()
        .filter(|d| d.ends_with('!') && !given.contains(&name(d)))
        .map(|d| format!("lacks {}", name(d)));
    let unknown = given.difference(&known).map(|g| format!("unknown {g}"));
    missing.chain(unknown).collect()
}

fn problem(request: &Request) -> Option<(u16, String)> {
    let method = request.method.as_str();
    let path: Vec<_> = request
        .url
        .path()
        .trim_start_matches('/')
        .split('/')
        .collect();
    // A literal one first: `releases/latest` is also a `releases/{}`.
    let described = described();
    let Some(call) = described
        .iter()
        .filter(|d| d.method == method && same_path(&d.path, &path))
        .min_by_key(|d| d.path.iter().filter(|s| **s == "{}").count())
    else {
        return Some((
            404,
            format!("GitHub has no {method} {}", request.url.path()),
        ));
    };
    let query = request
        .url
        .query_pairs()
        .map(|(k, _)| k.into_owned())
        .collect();
    let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
    let fields = body.as_object();
    let given = fields
        .map(|f| f.keys().cloned().collect())
        .unwrap_or_default();
    let mut wrong = wrong_names(&call.query, &query);
    wrong.extend(wrong_names(&call.body, &given));
    if fields.is_some_and(|f| f.values().any(Value::is_null)) {
        wrong.push("a null, which empties what it is for".to_string());
    }
    (!wrong.is_empty()).then(|| {
        let what = format!("{method} {}: {}", request.url.path(), wrong.join(", "));
        (422, what)
    })
}

struct Answer(Arc<StdMutex<Option<ResponseTemplate>>>);

impl Respond for Answer {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        if let Some((status, message)) = problem(request) {
            return ResponseTemplate::new(status).set_body_json(json!({"message": message}));
        }
        if let Some(set) = self.0.lock().expect("answer").clone() {
            return set;
        }
        if request.url.path().contains("/git/trees/") {
            return ResponseTemplate::new(200).set_body_json(json!({
                "tree": [{"path": "run", "mode": "100755"}, {"path": "a", "mode": "100644"}],
            }));
        }
        if request.url.path().ends_with("/zip") {
            return ResponseTemplate::new(302).insert_header("location", STORAGE);
        }
        // What the tools that make several calls take from one answer to the next.
        ResponseTemplate::new(200).set_body_json(json!({
            "sha": "made",
            "head": {"sha": "head"},
            "object": {"sha": "at"},
            "tree": {"sha": "tree"},
            "default_branch": "trunk",
            "node_id": "NODE",
            "steps": [{"number": 1, "conclusion": "success"}, {"number": 2, "conclusion": "failure"}],
            "data": {
                "addPullRequestReviewThread": {"thread": {"id": "THREAD"}},
                "node": {"pullRequest": {"number": 5, "repository": {"nameWithOwner": "O/r"}}},
                "repository": {"pullRequest": {"reviewThreads": {
                    "pageInfo": {"hasNextPage": true, "endCursor": "NEXT"},
                    "nodes": [{"id": "THREAD"}],
                }}},
                "done": {"thread": {"id": "THREAD"}},
            },
        }))
    }
}

/// A file with masks and callers, while this is kept.
pub struct Masks(tempfile::NamedTempFile);

impl Masks {
    pub fn with(masks: &str) -> Self {
        let file = tempfile::NamedTempFile::new().expect("file");
        std::fs::write(file.path(), masks).expect("masks");
        Self(file)
    }

    pub fn path(&self) -> &str {
        self.0.path().to_str().expect("path")
    }

    pub fn vars(&self) -> [(&str, &str); 3] {
        [
            ("GITHUB_SHARED", "true"),
            ("GITHUB_TOKEN", TOKEN),
            ("GITHUB_MASKS", self.path()),
        ]
    }
}

/// The stand-in, and a server whose GitHub it is.
pub struct Github {
    mock: MockServer,
    answer: Arc<StdMutex<Option<ResponseTemplate>>>,
    client: reqwest::Client,
    url: String,
    caller: Vec<&'static str>,
    shutdown: CancellationToken,
    server: JoinHandle<anyhow::Result<()>>,
}

impl Github {
    pub async fn with() -> Self {
        Self::shared("false").await
    }

    /// `true` as GITHUB_SHARED: a server that several share.
    pub async fn shared(shared: &str) -> Self {
        Self::by(&[("GITHUB_TOKEN", TOKEN), ("GITHUB_SHARED", shared)]).await
    }

    /// A shared server with these masks and callers.
    pub async fn masked(masks: &str) -> Self {
        Self::by(&Masks::with(masks).vars()).await
    }

    async fn by(vars: &[(&str, &str)]) -> Self {
        init_logging();
        let mock = MockServer::start().await;
        let answer = Arc::new(StdMutex::new(None));
        Mock::given(any())
            .respond_with(Answer(answer.clone()))
            .mount(&mock)
            .await;
        let base = mock.uri();
        let mut all = vars.to_vec();
        all.extend([
            ("GITHUB_API_BASE", base.as_str()),
            ("MCP_ALLOWED_HOSTS", "github.example, other.example:8000"),
            ("MCP_ALLOWED_ORIGINS", "https://app.example:443"),
        ]);
        let server = server(&all).expect("server");

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("listen");
        let url = format!("http://{}/mcp", listener.local_addr().expect("address"));
        let shutdown = CancellationToken::new();
        let server = tokio::spawn(serve_with_listener(
            server,
            listener,
            shutdown.child_token(),
        ));

        let github = Self {
            mock,
            answer,
            client: reqwest::Client::new(),
            url,
            caller: Vec::new(),
            shutdown,
            server,
        };
        let hello = github
            .post(
                &json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
                "protocolVersion": "2025-03-26", "capabilities": {},
                "clientInfo": {"name": "test", "version": "0"}}}),
            )
            .await;
        assert_eq!(hello.status(), 200);
        assert!(!hello.headers().contains_key("mcp-session-id"));
        github
    }

    /// The names that the next calls have, each in a header of its own.
    pub fn called_by(&mut self, names: &[&'static str]) {
        self.caller = names.to_vec();
    }

    /// What GitHub says from now on to a call that it has.
    pub fn answers(&self, answer: ResponseTemplate) {
        *self.answer.lock().expect("answer") = Some(answer);
    }

    async fn post(&self, message: &Value) -> reqwest::Response {
        let mut request = self
            .client
            .post(&self.url)
            .header("Accept", "application/json, text/event-stream")
            .json(message);
        for name in &self.caller {
            request = request.header(botwork_mcp_github::caller::CALLER_HEADER, *name);
        }
        request.send().await.expect("answer")
    }

    /// The status of a request that has this header set so.
    pub async fn status_with(&self, header: &str, value: &str) -> u16 {
        let request = self
            .client
            .post(&self.url)
            .header("Accept", "application/json, text/event-stream")
            .header(header, value)
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}));
        request.send().await.expect("answer").status().as_u16()
    }

    /// The answer to a message as JSON-RPC has it, an error too.
    pub async fn said(&self, method: &str, params: Value) -> Value {
        let message = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let text = self.post(&message).await.text().await.expect("text");
        text.lines()
            .filter_map(|line| serde_json::from_str(line.trim_start_matches("data:")).ok())
            .find(|answer: &Value| answer.get("result").or(answer.get("error")).is_some())
            .unwrap_or_else(|| panic!("no answer: {text}"))
    }

    async fn ask(&self, method: &str, params: Value) -> Value {
        let mut answer = self.said(method, params).await;
        assert!(answer.get("result").is_some(), "no result: {answer}");
        answer["result"].take()
    }

    /// What each tool says that it is for.
    pub async fn descriptions(&self) -> std::collections::BTreeMap<String, String> {
        let listed = self.ask("tools/list", json!({})).await;
        let text = |tool: &Value, name: &str| tool[name].as_str().expect(name).to_string();
        let tools = listed["tools"].as_array().expect("tools").iter();
        tools
            .map(|tool| (text(tool, "name"), text(tool, "description")))
            .collect()
    }

    /// The tool's answer, or its error.
    pub async fn tool(&self, name: &str, arguments: Value) -> Result<Value, String> {
        let result = self
            .ask("tools/call", json!({"name": name, "arguments": arguments}))
            .await;
        if result["isError"] == json!(true) {
            return Err(result["content"][0]["text"]
                .as_str()
                .unwrap_or("?")
                .to_string());
        }
        Ok(result["structuredContent"].clone())
    }

    /// The requests since the last time, as `METHOD path?query`, with their bodies.
    pub async fn asked(&self) -> Vec<(String, Value)> {
        let requests = self.mock.received_requests().await.expect("requests");
        for request in &requests {
            assert_eq!(request.headers["authorization"], format!("Bearer {TOKEN}"));
        }
        let asked = requests
            .iter()
            .map(|r| {
                let query = r.url.query().map(|q| format!("?{q}")).unwrap_or_default();
                (
                    format!("{} {}{query}", r.method, r.url.path()),
                    serde_json::from_slice(&r.body).unwrap_or(Value::Null),
                )
            })
            .collect();
        self.mock.reset().await;
        Mock::given(any())
            .respond_with(Answer(self.answer.clone()))
            .mount(&self.mock)
            .await;
        asked
    }

    /// What form of answer the last request asked for.
    pub async fn accepted(&self) -> String {
        let requests = self.mock.received_requests().await.expect("requests");
        let last = requests.last().expect("a request");
        last.headers["accept"].to_str().expect("text").to_string()
    }

    pub async fn stop(self) {
        self.shutdown.cancel();
        self.server.await.expect("join").expect("server");
    }
}

/// `o/r`, and these.
pub fn with(more: Value) -> Value {
    let mut all = json!({"owner": "o", "repo": "r"});
    for (name, value) in more.as_object().expect("object") {
        all[name] = value.clone();
    }
    all
}

/// The tools of a part.
pub fn names(part: &ToolRouter<GithubServer>) -> Vec<String> {
    let all = part.list_all().into_iter();
    all.map(|tool| tool.name.to_string()).collect()
}

/// Runs each tool of a part as in `samples`, which have to use them all, and every route.
pub async fn makes_only_calls_that_github_has(
    part: ToolRouter<GithubServer>,
    routes: &[Route],
    samples: &[(&str, Value)],
) {
    let github = Github::with().await;

    let tools: BTreeSet<_> = names(&part).into_iter().collect();
    let sampled: BTreeSet<_> = samples.iter().map(|(name, _)| name.to_string()).collect();
    assert_eq!(tools, sampled, "each tool needs a sample");

    let mut asked = Vec::new();
    for (name, arguments) in samples {
        if let Err(error) = github.tool(name, arguments.clone()).await {
            panic!("{name} {arguments}: {error}");
        }
        asked.extend(github.asked().await);
    }
    for route in routes {
        let path: Vec<_> = route.path.trim_start_matches('/').split('/').collect();
        let used = asked.iter().any(|(request, _)| {
            let (method, path_and_query) = request.split_once(' ').expect("request");
            let asked: Vec<_> = path_and_query
                .split('?')
                .next()
                .expect("path")
                .trim_start_matches('/')
                .split('/')
                .collect();
            let several = path.last() == Some(&"{*}");
            method == route.method
                && (asked.len() == path.len() || several && asked.len() > path.len())
                && path
                    .iter()
                    .zip(asked)
                    .all(|(r, a)| r.starts_with('{') || *r == a)
        });
        assert!(used, "no sample uses {route:?}");
    }
    github.stop().await;
    only_reads(samples).await;
}

/// Runs the same samples for callers with a mask. The tools that a mask can't have ask GitHub
/// nothing, and the others send only requests that read. If the repository is not in the mask, none
/// of them ask anything.
async fn only_reads(samples: &[(&str, Value)]) {
    let mut github = Github::masked(
        r#"
        masks:
          named: {repos: [x/y, O/R]}
          owned: {repos: ["x/*", "O/*"]}
          other: {repos: [o/r2, o2/r, "o2/*"]}
        callers: {named: named, owned: owned, other: other}
        "#,
    )
    .await;
    for (caller, listed) in [("named", true), ("owned", true), ("other", false)] {
        github.called_by(&[caller]);
        for (name, arguments) in samples {
            let call = json!({"name": name, "arguments": arguments});
            let said = github.said("tools/call", call).await;
            let asked = github.asked().await;
            for (request, body) in &asked {
                let query = body["query"]
                    .as_str()
                    .is_some_and(|q| q.starts_with("query"));
                assert!(
                    request.starts_with("GET /repos/o/r") || request == "POST /graphql" && query,
                    "{name}: {request}"
                );
            }
            if !TOOLS.contains(name) {
                assert!(said.get("error").is_some(), "{name} is a tool: {said}");
                assert_eq!(asked, [], "{name}");
            } else if !listed {
                let text = said["result"]["content"][0]["text"].as_str().expect("text");
                assert!(
                    text.starts_with("refused: this caller can't read"),
                    "{name}: {text}"
                );
                assert_eq!(asked, [], "{name}");
            } else if arguments["method"] == "get_sub_issues"
                || *name == "compare_commits"
                    && arguments["head"].as_str().is_some_and(|h| h.contains(':'))
            {
                assert_eq!(said["result"]["isError"], json!(true), "{name}: {said}");
                assert_eq!(asked, [], "{name}");
            } else {
                assert_ne!(said["result"]["isError"], json!(true), "{name}: {said}");
                assert!(!asked.is_empty(), "{name}");
            }
        }
    }
    github.stop().await;
}

/// GitHub's answer for these fields, with what a tool leaves out beside each, and the same as
/// the tool gives it.
pub fn long_and_short(fields: &[&str]) -> (Value, Value) {
    fn more(value: &mut Value) {
        if let Value::Object(had) = value {
            had.values_mut().for_each(more);
            had.insert("node_id".into(), json!("N"));
            had.insert("events_url".into(), json!("https://api.github.com/events"));
        }
    }
    let mut short = json!({});
    for field in fields {
        let mut at = &mut short;
        for name in field.split('.') {
            at = &mut at[name];
        }
        *at = json!(format!("its {field}"));
    }
    let mut long = short.clone();
    more(&mut long);
    (long, short)
}

/// Each of these tools gives its fields of what GitHub answers, and nothing else of it. With
/// a name, the list is in that field of the answer.
pub async fn answers_are_short(tools: &[(&str, Value, Option<&str>, &[&str])]) {
    let github = Github::with().await;
    for (tool, arguments, list, fields) in tools {
        let (long, short) = long_and_short(fields);
        let answer = |all: Value| match list {
            // The head is for a tool that asks for the pull request first.
            Some(list) => json!({"total_count": 1, "head": {"sha": "head"}, *list: [all]}),
            None => json!([all]),
        };
        github.answers(ResponseTemplate::new(200).set_body_json(answer(long)));
        let given = github.tool(tool, arguments.clone()).await;
        let given = given.unwrap_or_else(|error| panic!("{tool} {arguments}: {error}"));
        assert_eq!(given, json!({"data": answer(short)}), "{tool} {arguments}");
    }
    github.stop().await;
}

/// A page's cursor leads to the next, and the token is in no answer. `field` is one that the
/// tool gives.
pub async fn pages_and_keeps_the_token(tool: &str, arguments: Value, field: &str) {
    let github = Github::with().await;

    github.answers(
        ResponseTemplate::new(200)
            .insert_header("link", "<https://example.invalid/x?page=2>; rel=\"next\"")
            .set_body_json(json!([{field: TOKEN, "events_url": "https://api.github.com/events"}])),
    );
    let first = github.tool(tool, arguments.clone()).await.expect("page");
    assert_eq!(
        first,
        json!({"data": [{field: "[REDACTED]"}], "cursor": "page=2"})
    );
    let mut next = arguments.clone();
    next["cursor"] = first["cursor"].clone();
    github.tool(tool, next).await.expect("next page");
    let asked = github.asked().await;
    assert!(asked[1].0.ends_with("?page=2"), "{asked:?}");

    github.answers(ResponseTemplate::new(401).set_body_string(format!("bad token: {TOKEN}")));
    let error = github.tool(tool, arguments).await.expect_err("401");
    assert!(
        error.contains("[REDACTED]") && !error.contains(TOKEN),
        "{error}"
    );
    github.stop().await;
}

#[test]
fn the_stand_in_refuses_what_github_does_not_have() {
    let request = |method: &str, path: &str, body: Value| Request {
        url: format!("http://x{path}").parse().expect("url"),
        method: method.parse().expect("method"),
        headers: Default::default(),
        body: body.to_string().into_bytes(),
    };
    let status = |method, path, body| problem(&request(method, path, body)).map(|(s, _)| s);
    // The first draft's calls.
    for (method, path) in [
        ("POST", "/repos/o/r/contents"),
        ("POST", "/repos/o/r/branches"),
        ("GET", "/repos/o/r/pulls/5/status"),
        ("GET", "/repos/o/r/pulls/5/check-runs"),
        ("POST", "/repos/o/r/pulls/5/reviews/7/comments"),
    ] {
        assert_eq!(
            status(method, path, json!({})),
            Some(404),
            "{method} {path}"
        );
    }
    let issue = "/repos/o/r/issues/5";
    assert_eq!(status("PATCH", issue, json!({"state": "closed"})), None);
    assert_eq!(status("PATCH", issue, json!({"body": null})), Some(422));
    assert_eq!(status("PATCH", issue, json!({"colour": "red"})), Some(422));
    assert_eq!(
        status("POST", "/repos/o/r/git/refs", json!({"ref": "x"})),
        Some(422)
    );
    assert_eq!(
        status("GET", "/search/code?q=x&detail=y", json!({})),
        Some(422)
    );
}

/// On a shared server a call has one caller's name or isn't made, and what is `off` isn't made
/// for anybody, while `on` is.
pub async fn shares(routes: &[Route], on: &[(&str, Value)], off: &[(&str, Value)]) {
    for route in routes {
        assert!(
            settled(route),
            "is {route:?} on or off? caller.rs has to say"
        );
    }
    let mut github = Github::shared("true").await;
    for (names, wrong) in [
        (&[][..], "has no caller's name"),
        (&[""], "has no caller's name"),
        (&["Alice"], "only a-z, 0-9 and -"),
        (&["a b"], "only a-z, 0-9 and -"),
        (&["alice", "bob"], "more than one caller's name"),
    ] {
        github.called_by(names);
        for (name, arguments) in on.iter().chain(off) {
            let error = github.tool(name, arguments.clone()).await;
            let error = error.expect_err("no name");
            assert!(error.contains(wrong), "{names:?} {error}");
        }
    }
    github.called_by(&["alice"]);
    for (name, arguments) in off {
        let error = github.tool(name, arguments.clone()).await.expect_err(name);
        assert!(error.starts_with("refused: "), "{name}: {error}");
    }
    let changed = |asked: Vec<(String, Value)>| {
        let all = asked.into_iter().map(|a| a.0);
        all.filter(|a| !a.starts_with("GET ")).collect::<Vec<_>>()
    };
    assert_eq!(changed(github.asked().await), Vec::<String>::new());
    for (name, arguments) in on {
        let answer = github.tool(name, arguments.clone()).await;
        assert!(answer.is_ok(), "{name}: {answer:?}");
    }
    // The name is each request's own: nothing is left of the one before.
    github.called_by(&[]);
    let (name, arguments) = &on[0];
    assert!(github.tool(name, arguments.clone()).await.is_err());
    github.stop().await;
}
