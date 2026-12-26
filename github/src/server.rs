use rmcp::{
    handler::server::{router::tool::ToolRouter, tool::ToolCallContext},
    model::{
        CallToolRequestParams, CallToolResponse, Implementation, ServerCapabilities, ServerConfig,
    },
    service::RequestContext,
    tool_handler, ErrorData, RoleServer, ServerHandler,
};

use crate::{caller, client::Client};

pub const NAME: &str = "mcp-github";

/// The one server, with every tool of `tools`.
#[derive(Debug, Clone)]
pub struct GithubServer {
    tool_router: ToolRouter<Self>,
    pub(crate) client: Client,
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
            client: Client::from_vars(var)?,
        })
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for GithubServer {
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let (extensions, tool) = (context.extensions.clone(), request.name.to_string());
        let call = ToolCallContext::new(self, request, context);
        caller::called(&extensions, &tool, self.tool_router.call(call)).await
    }

    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(NAME, env!("CARGO_PKG_VERSION")))
    }
}
