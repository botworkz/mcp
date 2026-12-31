use std::panic::AssertUnwindSafe;

use futures_util::FutureExt;
use rmcp::{
    handler::server::{router::tool::ToolRouter, tool::ToolCallContext},
    model::{
        CacheScope, CallToolRequestParams, CallToolResponse, Extensions, Implementation,
        ListToolsResult, PaginatedRequestParams, ProtocolVersion, ServerCapabilities, ServerConfig,
        Tool,
    },
    service::RequestContext,
    tool_handler, ErrorData, RoleServer, ServerHandler,
};

use crate::{caller, client::Client, masks::Mask, transport::Allowed};

pub const NAME: &str = "mcp-github";

/// The one server, with every tool of `tools`.
#[derive(Debug, Clone)]
pub struct GithubServer {
    tool_router: ToolRouter<Self>,
    pub(crate) client: Client,
    pub(crate) allowed: Allowed,
}

impl GithubServer {
    /// By the process's environment.
    pub fn from_env() -> anyhow::Result<Self> {
        // What isn't UTF-8 is a wrong value, not one that isn't set.
        Self::from_vars(|name| Some(std::env::var_os(name)?.to_string_lossy().into_owned()))
    }

    /// By these variables alone. Tests give theirs here: a change of the process's environment
    /// races with every thread that reads it.
    pub fn from_vars(var: impl Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        Ok(Self {
            tool_router: Self::repos_router()
                + Self::issues_router()
                + Self::pulls_router()
                + Self::contents_router()
                + Self::actions_router(),
            allowed: Allowed::from_vars(&var)?,
            client: Client::from_vars(var)?,
        })
    }

    /// The mask of who asks, if they have one. Who isn't in the file has the default, or nothing.
    fn mask(&self, request: &Extensions) -> Result<Option<&Mask>, ErrorData> {
        let Some(masks) = &self.client.masks else {
            return Ok(None);
        };
        let refused = |why: String| ErrorData::invalid_request(why, None);
        let caller = caller::name_in(request).map_err(|why| refused(format!("refused: {why}")))?;
        masks.of(&caller).map_err(|e| refused(e.to_string()))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for GithubServer {
    /// As rmcp's own, but for the mask.
    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        rmcp::handler::server::common::reject_cursor(request.as_ref())?;
        let mask = self.mask(&context.extensions)?;
        let has = |tool: &Tool| mask.is_none_or(|mask| mask.has_tool(&tool.name));
        let tools = self.tool_router.list_all().into_iter().filter(has);
        let mut all = ListToolsResult::with_all_items(tools.collect());
        let new = |version| version >= ProtocolVersion::V_2026_07_28;
        if context.protocol_version().is_some_and(new) {
            let public = self.client.masks.is_none();
            all.ttl_ms = Some(0);
            all.cache_scope = Some(if public {
                CacheScope::Public
            } else {
                CacheScope::Private
            });
        }
        Ok(all)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let (extensions, tool) = (context.extensions.clone(), request.name.to_string());
        if self
            .mask(&extensions)?
            .is_some_and(|mask| !mask.has_tool(&tool))
        {
            let caller = caller::name_in(&extensions).unwrap_or_default();
            tracing::warn!("[{NAME}] refused {caller} {tool:?}: it is not in the caller's mask");
            return Err(ErrorData::invalid_params("tool not found", None));
        }
        let call = ToolCallContext::new(self, request, context);
        let run = caller::called(&extensions, &tool, self.tool_router.call(call));
        // A panic ends the task that rmcp runs this in, and then nobody answers the request. The
        // panic's own message is in the log, and not in the answer, as it may quote a file or a
        // login. No state is left half changed: a server has none but its client.
        AssertUnwindSafe(run)
            .catch_unwind()
            .await
            .unwrap_or_else(|_| {
                tracing::error!("[{NAME}] {tool:?} panicked");
                Err(ErrorData::internal_error(
                    format!(
                        "{tool} failed by a fault in the server. If it changes something, \
                     check whether it did before calling it again"
                    ),
                    None,
                ))
            })
    }

    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(NAME, env!("CARGO_PKG_VERSION")))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::{json, Value};
    use tokio::net::TcpListener;
    use tokio_util::sync::CancellationToken;

    use super::*;

    #[rmcp::tool_router(router = faulty_router)]
    impl GithubServer {
        #[rmcp::tool(name = "faulty", description = "Panics")]
        async fn faulty(&self) -> String {
            tokio::task::yield_now().await;
            panic!("a detail for the log")
        }
    }

    #[tokio::test]
    async fn a_tool_that_panics_answers_with_an_error() {
        let mut server = GithubServer::from_vars(|_| None).expect("server");
        server.tool_router.merge(GithubServer::faulty_router());
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("listen");
        let url = format!("http://{}/mcp", listener.local_addr().expect("address"));
        let stop = CancellationToken::new();
        let served = tokio::spawn(crate::serve_with_listener(server, listener, stop.clone()));

        // Twice: the server is still there after the first.
        for id in 1..=2 {
            let call = json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                "params": {"name": "faulty", "arguments": {}}});
            let answer = reqwest::Client::new()
                .post(&url)
                .header("Accept", "application/json, text/event-stream")
                .timeout(Duration::from_secs(10))
                .json(&call)
                .send()
                .await
                .expect("answer");
            let text = answer.text().await.expect("an answer in time");
            let answer: Value = text
                .lines()
                .find_map(|line| serde_json::from_str(line.trim_start_matches("data:")).ok())
                .unwrap_or_else(|| panic!("no answer: {text}"));
            assert_eq!(answer["id"], id);
            assert_eq!(answer["error"]["code"], -32603, "{answer}");
            assert!(!text.contains("a detail"), "{text}");
        }
        stop.cancel();
        served.await.expect("server").expect("no error");
    }
}
