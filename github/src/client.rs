use std::time::Duration;

use reqwest::{header, Method, StatusCode, Url};
use rmcp::handler::server::wrapper::Json;
use secrecy::ExposeSecret;
use serde_json::{json, Value};

use crate::{
    auth::Auth,
    caller,
    error::GithubError,
    log::Tail,
    masks::{Mask, Masks},
    pagination::{apply_cursor, next_cursor},
    pick::pick_of,
    retry::{retry_delay, Patience},
    route::{Call, Route},
    tool::{ToolOutput, ToolResult},
};

/// GitHub's other API, for the little that REST can't do. The queries are the program's,
/// and what a caller gives goes in as variables.
pub const GRAPHQL: Route = Route {
    method: "POST",
    path: "/graphql",
};

/// A log can have hundreds of megabytes.
const LOG_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone)]
pub struct Client {
    http: reqwest::Client,
    /// Goes where it is sent and no further, with nothing of its own.
    plain: reqwest::Client,
    /// For requests that change something, and for all requests of a caller with a mask. It follows
    /// no redirect, so a request goes to the repository that was named or fails.
    stays: reqwest::Client,
    base_url: Url,
    auth: Auth,
    shared: bool,
    /// What each caller may read. Without it, all of them have what the server has.
    pub(crate) masks: Option<Masks>,
}

#[derive(Debug, Clone)]
pub struct ResponsePayload {
    pub body: Value,
    pub cursor: Option<String>,
    pub calls_left: Option<u64>,
    /// What the login may do, for a token that has scopes. A fine-grained one has none to say.
    pub scopes: Option<Vec<String>>,
}

impl Client {
    /// Without a login it reads what is public. Callers who share a server share its login, so
    /// that one has to have it.
    pub fn from_vars(var: impl Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        let shared = caller::shared(&var)?;
        let masks = Masks::from_vars(shared, &var)?;
        let auth = Auth::from_vars(shared, &var)?;
        let base = var("GITHUB_API_BASE").unwrap_or_else(|| "https://api.github.com".to_string());
        let timeout_secs = var("GITHUB_REQUEST_TIMEOUT_SECS")
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(30);

        let mut default_headers = header::HeaderMap::new();
        default_headers.insert(
            header::ACCEPT,
            header::HeaderValue::from_static("application/vnd.github+json"),
        );
        default_headers.insert(
            "x-github-api-version",
            header::HeaderValue::from_static("2022-11-28"),
        );

        let builder = || {
            reqwest::Client::builder()
                .user_agent("botwork-mcp-github")
                .timeout(Duration::from_secs(timeout_secs))
                // The system's certificates, so SSL_CERT_FILE too, not a list built in.
                .tls_built_in_webpki_certs(false)
                .tls_built_in_native_certs(true)
        };
        let http = builder().default_headers(default_headers.clone()).build()?;
        let stays = builder()
            .default_headers(default_headers)
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let plain = builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;

        Ok(Self {
            http,
            plain,
            stays,
            base_url: Url::parse(&base)?,
            auth,
            shared,
            masks,
        })
    }

    /// A tool's call, and its answer as the tool gives it.
    pub async fn tool(&self, call: Call) -> ToolResult {
        let out = self.send(call).await.map_err(|e| e.to_string())?;
        Ok(Json(ToolOutput {
            data: out.body,
            cursor: out.cursor,
            calls_left: out.calls_left,
        }))
    }

    /// Before every call, a log's too.
    fn check(&self, call: &Call, url: &Url) -> Result<(), GithubError> {
        if self.shared {
            caller::check(call)?;
        }
        let Some(mask) = self.mask()? else {
            return Ok(());
        };
        mask.allows(call, url).map_err(|why| {
            tracing::warn!("[mcp-github] refused {}: {why}", caller::said(call));
            GithubError::Refused(why)
        })
    }

    /// The mask of who is calling, if they have one.
    fn mask(&self) -> Result<Option<&Mask>, GithubError> {
        match &self.masks {
            Some(masks) => masks.of(&caller::name()?),
            None => Ok(None),
        }
    }

    /// GraphQL says 200 to a query that failed, with the reasons in `errors`. The pull request
    /// that it is about is for the log.
    pub async fn graphql(
        &self,
        (owner, repo, pull): (&str, &str, u64),
        query: &'static str,
        variables: Value,
    ) -> Result<Value, GithubError> {
        let call = GRAPHQL
            .call(&[])
            .about(owner, repo)
            .note(&format!("#{pull}"))
            .body(json!({"query": query, "variables": variables}));
        let said = caller::said(&call);
        let mut answer = self.send(call).await?.body;
        match answer.get("errors") {
            None | Some(Value::Null) => Ok(answer["data"].take()),
            Some(errors) => {
                tracing::info!("[mcp-github] {said} -> it failed, or a part of it");
                Err(GithubError::from_status(
                    StatusCode::OK,
                    &errors.to_string(),
                ))
            }
        }
    }

    /// Whether GitHub is a test's own, on this machine: only then may a log come over http.
    fn is_a_tests(&self) -> bool {
        let host = self.base_url.host_str().unwrap_or_default();
        host.trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
    }

    /// Asks for something that GitHub keeps in its storage: the answer, and the address that it
    /// leads to, if it does. The address is itself a login for some minutes, so it is in no
    /// error and not logged.
    async fn stored(&self, call: Call) -> Result<(reqwest::Response, Option<Url>), GithubError> {
        let hidden = |e: reqwest::Error| GithubError::Http(e.without_url());
        let url = call.url(&self.base_url)?;
        self.check(&call, &url)?;
        let mut request = self.plain.get(url);
        if let Some(token) = self.auth.token() {
            request = request.bearer_auth(token.expose_secret());
        }
        let response = request.send().await.map_err(|e| {
            self.log_no_answer(&call);
            hidden(e)
        })?;
        let status = response.status();
        self.log_answer(&call, status);

        if status.is_redirection() {
            let address = response
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| Url::parse(v).ok())
                .filter(|to| to.scheme() == "https" || to.scheme() == "http" && self.is_a_tests())
                .ok_or_else(|| GithubError::Input("GitHub gave no address for it".into()))?;
            if address.origin() == self.base_url.origin() {
                return Err(GithubError::Input(
                    "the repository has moved: use its new name".into(),
                ));
            }
            return Ok((response, Some(address)));
        }
        if !status.is_success() {
            let text = response.text().await.map_err(hidden)?;
            return Err(GithubError::from_status(status, &self.auth.redact(&text)));
        }
        Ok((response, None))
    }

    /// A call and its answer, for the log. On a shared server it says who called, and which
    /// repository it was about.
    fn log_answer(&self, call: &Call, answer: impl std::fmt::Display) {
        if self.shared {
            tracing::info!("[mcp-github] {} -> {answer}", caller::said(call));
        } else {
            let route = call.route;
            tracing::info!("[mcp-github] {} {} -> {answer}", route.method, route.path);
        }
    }

    fn log_no_answer(&self, call: &Call) {
        if self.shared {
            self.log_answer(call, "no answer");
        }
    }

    /// Whose login it has, for the log.
    pub(crate) fn login(&self) -> &'static str {
        match (self.shared, self.auth.token()) {
            (true, _) if self.masks.is_some() => {
                "with a login that its callers share, by their masks"
            }
            (true, _) => "with a login that its callers share",
            (false, Some(_)) => "with a login, for whoever reaches it",
            (false, None) => "without a login",
        }
    }

    /// Where GitHub's storage has a file, for the caller to fetch: whoever has the address can,
    /// until it ends.
    pub async fn address(&self, call: Call) -> Result<Url, GithubError> {
        let (_, address) = self.stored(call).await?;
        address.ok_or_else(|| GithubError::Input("GitHub gave no address for it".into()))
    }

    /// Lines of a log, which is fetched from GitHub's storage without the token.
    pub async fn log(&self, call: Call, mut tail: Tail) -> Result<Tail, GithubError> {
        tail.hide(&self.auth);
        let hidden = |e: reqwest::Error| GithubError::Http(e.without_url());
        let path = call.route.path;
        let (mut response, address) = self.stored(call).await?;
        if let Some(address) = address {
            let request = self.plain.get(address).timeout(LOG_TIMEOUT);
            response = request.send().await.map_err(hidden)?;
            let status = response.status();
            tracing::info!("[mcp-github] {path}, the log -> {status}");
            if !status.is_success() {
                // What the storage says could quote the address.
                return Err(GithubError::from_status(
                    status,
                    "GitHub's storage refused the log",
                ));
            }
        }
        while let Some(chunk) = response.chunk().await.map_err(hidden)? {
            tail.push(&chunk);
            if tail.full() {
                break;
            }
        }
        Ok(tail.finish())
    }

    pub async fn send(&self, call: Call) -> Result<ResponsePayload, GithubError> {
        let mut url = call.url(&self.base_url)?;
        let method = Method::from_bytes(call.route.method.as_bytes())
            .map_err(|e| GithubError::Input(e.to_string()))?;
        if let Some(cursor) = &call.cursor {
            apply_cursor(&mut url, cursor)?;
        } else if !call.query.is_empty() {
            url.query_pairs_mut().extend_pairs(&call.query);
        }
        self.check(&call, &url)?;

        let reads = call.reads();
        // With a mask, a redirect could lead to a repository that isn't listed.
        let stays = !reads || self.mask()?.is_some();
        let http = if stays { &self.stays } else { &self.http };

        let mut patience = Patience::default();
        loop {
            let mut req = http.request(method.clone(), url.clone());
            if let Some(token) = self.auth.token() {
                req = req.bearer_auth(token.expose_secret());
            }
            if let Some(media_type) = call.accept {
                req = req.header(header::ACCEPT, media_type);
            }
            if let Some(payload) = &call.body {
                req = req.json(payload);
            }

            let response = match req.send().await {
                Ok(response) => response,
                Err(e) => {
                    // GitHub may have done it all the same.
                    self.log_no_answer(&call);
                    return Err(e.into());
                }
            };
            let status = response.status();
            self.log_answer(&call, status);

            if status == StatusCode::TOO_MANY_REQUESTS
                || (status == StatusCode::FORBIDDEN
                    && response
                        .headers()
                        .get("x-ratelimit-remaining")
                        .and_then(|v| v.to_str().ok())
                        == Some("0"))
            {
                let wait = patience.wait(retry_delay(response.headers()))?;
                tokio::time::sleep(wait).await;
                continue;
            }

            let headers = response.headers().clone();
            let text = response.text().await?;
            let redacted = self.auth.redact(&text);

            if !status.is_success() {
                return Err(GithubError::from_status(status, &redacted));
            }

            let body = match call.accept {
                Some(_) => Value::String(redacted),
                None => serde_json::from_str(&redacted).unwrap_or(Value::String(redacted)),
            };
            let body = match call.only {
                Some((list, fields)) => pick_of(body, list, fields),
                None => body,
            };
            return Ok(ResponsePayload {
                body,
                cursor: next_cursor(&headers),
                calls_left: headers
                    .get("x-ratelimit-remaining")
                    .and_then(|v| v.to_str().ok()?.parse().ok()),
                scopes: headers
                    .get("x-oauth-scopes")
                    .and_then(|v| v.to_str().ok())
                    .map(|v| v.split(',').map(str::trim))
                    .map(|v| v.filter(|s| !s.is_empty()).map(str::to_string).collect()),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::Part;
    use wiremock::{
        matchers::{method, path},
        Mock, MockServer, ResponseTemplate,
    };

    /// With a login, for a GitHub at this address.
    fn client(base: &str) -> Client {
        with_vars(&[("GITHUB_API_BASE", base), ("GITHUB_TOKEN", "test-token")])
    }

    fn with_vars(vars: &[(&str, &str)]) -> Client {
        let var = |name: &str| {
            let set = vars.iter().find(|(n, _)| *n == name);
            set.map(|(_, value)| value.to_string())
        };
        Client::from_vars(var).expect("client")
    }

    const USER: Route = Route {
        method: "GET",
        path: "/user",
    };
    const TAGS: Route = Route {
        method: "GET",
        path: "/repos/{}/{}/tags",
    };

    #[tokio::test]
    async fn redacts_token_from_error() {
        let mock = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(401).set_body_string("bad token: test-token"))
            .mount(&mock)
            .await;

        let client = client(&mock.uri());
        let err = client
            .send(USER.call(&[]))
            .await
            .expect_err("request should fail");
        let msg = err.to_string();
        assert!(!msg.contains("test-token"));
        assert!(msg.contains("[REDACTED]"));
    }

    #[tokio::test]
    async fn a_cursor_never_leaves_githubs_api() {
        let (api, other) = (MockServer::start().await, MockServer::start().await);
        Mock::given(method("GET"))
            .and(path("/repos/o/r/tags"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header(
                        "link",
                        format!("<{}/tags?page=2>; rel=\"next\"", other.uri()).as_str(),
                    )
                    .set_body_string("[]"),
            )
            .mount(&api)
            .await;

        let client = client(&api.uri());
        let tags = |cursor| client.send(TAGS.call(&[&"o", &"r"]).cursor(cursor));

        let first = tags(None).await.expect("first page");
        assert_eq!(first.cursor.as_deref(), Some("page=2"));
        tags(first.cursor).await.expect("second page");
        let err = tags(Some(format!("{}/tags?page=2", other.uri()))).await;
        assert!(matches!(err, Err(GithubError::Input(_))));

        let asked = api.received_requests().await.expect("requests");
        let queries: Vec<_> = asked.iter().map(|r| r.url.query()).collect();
        assert_eq!(queries, [None, Some("page=2")]);
        assert!(other
            .received_requests()
            .await
            .expect("requests")
            .is_empty());
    }

    #[tokio::test]
    async fn a_log_is_fetched_without_the_token() {
        let (api, storage) = (MockServer::start().await, MockServer::start().await);
        let to = |address: String| {
            ResponseTemplate::new(302).insert_header("location", address.as_str())
        };
        for (repo, answer) in [
            ("ok", to(format!("{}/log?sig=SECRET", storage.uri()))),
            ("gone", to(format!("{}/gone?sig=SECRET", storage.uri()))),
            ("dead", to("http://127.0.0.1:1/log?sig=SECRET".into())),
            ("file", to("file:///etc/passwd".into())),
            ("again", to(format!("{}/again", storage.uri()))),
            ("moved", to(format!("{}/repos/o/new/tags", api.uri()))),
        ] {
            Mock::given(path(format!("/repos/o/{repo}/tags")))
                .and(wiremock::matchers::header(
                    "authorization",
                    "Bearer test-token",
                ))
                .respond_with(answer)
                .mount(&api)
                .await;
        }
        Mock::given(path("/log"))
            .respond_with(ResponseTemplate::new(200).set_body_string(format!(
                "a\nb test-token\n{}test-token\n",
                "x".repeat(1_991)
            )))
            .mount(&storage)
            .await;
        Mock::given(path("/gone"))
            .respond_with(ResponseTemplate::new(403).set_body_string("no: /gone?sig=SECRET"))
            .mount(&storage)
            .await;
        Mock::given(path("/again"))
            .respond_with(to(api.uri()))
            .mount(&storage)
            .await;

        let client = client(&api.uri());
        let log =
            |repo: &'static str| client.log(TAGS.call(&[&"o", &repo]), Tail::new(Part::End, 2));

        let tail = log("ok").await.expect("log");
        // The last line is cut within what stands for the login.
        let cut = format!("b [REDACTED]\n{}[REDACTED…", "x".repeat(1_991));
        assert_eq!((tail.text(), tail.left_out()), (cut.as_str(), 1));
        // Nobody can ask what the login has in it.
        for (text, found) in [("test-t", ""), ("b [red", "2: b [REDACTED]")] {
            let part = Tail::new(Part::With(text.into()), 2);
            let tail = client.log(TAGS.call(&[&"o", &"ok"]), part).await;
            assert_eq!(tail.expect("log").text(), found, "{text}");
        }
        for repo in ["gone", "dead", "file", "again", "moved"] {
            let error = log(repo).await.expect_err(repo).to_string();
            assert!(!error.contains("SECRET"), "{error}");
        }
        for request in storage.received_requests().await.expect("requests") {
            assert!(!request.headers.contains_key("authorization"));
        }
    }

    #[tokio::test]
    async fn a_log_comes_over_http_only_from_this_machine() {
        for (base, http) in [
            ("http://127.0.0.1:1", true),
            ("http://[::1]:1", true),
            ("http://proxy.example:80", false),
            ("https://api.github.com", false),
        ] {
            let client = client(base);
            assert_eq!(client.is_a_tests(), http, "{base}");
        }
    }

    #[tokio::test]
    async fn a_long_wait_is_the_callers_to_decide() {
        let mock = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "3600"))
            .expect(1)
            .mount(&mock)
            .await;

        let client = client(&mock.uri());
        let err = client.send(USER.call(&[])).await;
        assert!(matches!(err, Err(GithubError::RateLimited(3600))));
    }

    #[tokio::test]
    async fn the_last_try_too_says_that_it_is_a_limit() {
        let mock = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "0"))
            .expect(3)
            .mount(&mock)
            .await;

        let client = client(&mock.uri());
        let err = client.send(USER.call(&[])).await;
        assert!(matches!(err, Err(GithubError::RateLimited(0))), "{err:?}");
    }

    /// This is checked in the client, so it holds for any tool.
    #[tokio::test]
    async fn a_mask_lets_nothing_be_written() {
        let mock = MockServer::start().await;
        Mock::given(wiremock::matchers::any())
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"data": {}}"#))
            .mount(&mock)
            .await;
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("masks");
        let masks = "{masks: {a: {repos: [o/r]}}, callers: {alice: a}}";
        std::fs::write(&file, masks).expect("file");
        let client = with_vars(&[
            ("GITHUB_API_BASE", &mock.uri()),
            ("GITHUB_SHARED", "true"),
            ("GITHUB_TOKEN", "test-token"),
            ("GITHUB_MASKS", file.to_str().expect("path")),
        ]);
        let (alice, bob) = (called_by("alice"), called_by("bob"));

        // The ones that a shared server allows.
        for (method, path) in [
            ("POST", "/repos/{}/{}/issues"),
            ("PATCH", "/repos/{}/{}/pulls/{}"),
            ("DELETE", "/repos/{}/{}/issues/{}/assignees"),
        ] {
            let values: &[&(dyn std::fmt::Display + Sync)] = &[&"o", &"r", &"5"];
            let call = Route { method, path }.call(&values[..path.matches("{}").count()]);
            let err = caller::called(&alice, "a_tool", client.send(call)).await;
            let text = err.expect_err(path).to_string();
            assert_eq!(text, "refused: this caller can only read", "{path}");
        }
        for (who, repo, query) in [
            (&alice, "r", "mutation {}"),
            (&alice, "r", "{}"),
            (&alice, "s", "query {}"),
            (&bob, "r", "query {}"),
        ] {
            let ask = client.graphql(("o", repo, 5), query, json!({}));
            let err = caller::called(who, "a_tool", ask).await;
            assert!(
                matches!(err, Err(GithubError::Refused(_))),
                "{repo} {query}"
            );
        }
        let user = client.send(USER.call(&[]));
        assert!(caller::called(&alice, "a_tool", user).await.is_err());
        assert!(mock.received_requests().await.expect("requests").is_empty());

        let ask = client.graphql(("o", "r", 5), "query {}", json!({}));
        caller::called(&alice, "a_tool", ask)
            .await
            .expect("a query");
        let tags = client.send(TAGS.call(&[&"O", &"R"]));
        caller::called(&alice, "a_tool", tags).await.expect("tags");
    }

    /// A request with this caller's name.
    fn called_by(name: &str) -> rmcp::model::Extensions {
        let request = http::Request::builder().header(caller::CALLER_HEADER, name);
        let (parts, ()) = request.body(()).expect("request").into_parts();
        let mut extensions = rmcp::model::Extensions::new();
        extensions.insert(parts);
        extensions
    }

    #[tokio::test]
    async fn graphqls_errors_are_errors() {
        let mock = MockServer::start().await;
        Mock::given(path("/graphql"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(
                    r#"{"data": null, "errors": [{"message": "no such review"}]}"#,
                ),
            )
            .mount(&mock)
            .await;

        let client = client(&mock.uri());
        let err = client
            .graphql(("o", "r", 5), "mutation {}", json!({}))
            .await;
        assert!(err
            .expect_err("error")
            .to_string()
            .contains("no such review"));
    }

    /// Keeps what is logged on this thread.
    #[derive(Clone, Default)]
    struct Kept(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Kept {
        fn write(&mut self, some: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("log").extend(some);
            Ok(some.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn the_log_of_a_shared_server_says_who_read_and_changed_what() {
        const COMMENT: Route = Route {
            method: "POST",
            path: "/repos/{}/{}/issues/{}/comments",
        };
        const FILE: Route = Route {
            method: "GET",
            path: "/repos/{}/{}/contents/{*}",
        };
        const LOG: Route = Route {
            method: "GET",
            path: "/repos/{}/{}/actions/jobs/{}/logs",
        };
        const SEARCH: Route = Route {
            method: "GET",
            path: "/search/code",
        };
        let api = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_string("{}"))
            .mount(&api)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string("{\"errors\": []}"))
            .mount(&api)
            .await;
        let shared = |base: &str| {
            with_vars(&[
                ("GITHUB_TOKEN", "test-token"),
                ("GITHUB_SHARED", "true"),
                ("GITHUB_API_BASE", base),
            ])
        };
        let (client, dead) = (shared(&api.uri()), shared("http://127.0.0.1:1"));

        let log = Kept::default();
        let to = log.clone();
        let _log = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_ansi(false)
                .without_time()
                .with_writer(move || to.clone())
                .finish(),
        );
        let (parts, ()) = http::Request::builder()
            .header(caller::CALLER_HEADER, "alice")
            .body(())
            .expect("request")
            .into_parts();
        let mut request = rmcp::model::Extensions::new();
        request.insert(parts);
        caller::called(&request, "a_tool", async {
            let call = || {
                COMMENT
                    .call(&[&"o", &"r", &7])
                    .note("ci\n.yml")
                    .body(json!({"body": "TEXT"}))
            };
            client.send(call()).await.expect("answer");
            dead.send(call()).await.expect_err("nobody there");
            let query = client.graphql(("o", "r", 5), "mutation {}", json!({"t": "TEXT"}));
            query.await.expect_err("it failed");

            let file = || FILE.call(&[&"o", &"r", &"TEXT"]);
            client.send(file()).await.expect("answer");
            dead.send(file()).await.expect_err("nobody there");
            let search = SEARCH.call(&[]).query("q", Some("TEXT"));
            client.send(search).await.expect("answer");
            let log = || LOG.call(&[&"o", &"r", &9]);
            client.stored(log()).await.expect("answer");
            dead.stored(log()).await.expect_err("nobody there");
        })
        .await;
        let log = String::from_utf8(log.0.lock().expect("log").clone()).expect("text");
        for line in [
            "alice a_tool \"o/r\" 7 \"ci\\n.yml\" (POST /repos/{}/{}/issues/{}/comments) -> 200 OK",
            "alice a_tool \"o/r\" 7 \"ci\\n.yml\" (POST /repos/{}/{}/issues/{}/comments) -> no answer",
            "alice a_tool \"o/r\" \"#5\" (POST /graphql) -> it failed",
            "alice a_tool \"o/r\" (GET /repos/{}/{}/contents/{*}) -> 200 OK",
            "alice a_tool \"o/r\" (GET /repos/{}/{}/contents/{*}) -> no answer",
            "alice a_tool \"no repository\" (GET /search/code) -> 200 OK",
            "alice a_tool \"o/r\" 9 (GET /repos/{}/{}/actions/jobs/{}/logs) -> 200 OK",
            "alice a_tool \"o/r\" 9 (GET /repos/{}/{}/actions/jobs/{}/logs) -> no answer",
        ] {
            assert!(log.contains(line), "{line}\n{log}");
        }
        assert!(!log.contains("TEXT"), "{log}");
    }
}
