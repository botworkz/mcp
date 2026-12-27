use anyhow::Context;
use axum::Router;
use rmcp::{
    handler::server::wrapper::Parameters,
    model::{Implementation, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
    },
    ServerHandler,
};
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use tracing::info;

use crate::{Bucket, Config, Directory, Service, Store};

/// The repository's VERSION, as it was when this was built.
const VERSION: &str = include_str!("../../VERSION").trim_ascii();
const NAME: &str = "mcp-lint";
/// Nothing checks who calls, so only this host can, unless LINT_MCP_LISTEN says otherwise.
const DEFAULT_LISTEN: &str = "127.0.0.1:8000";

#[derive(Clone)]
pub struct LintServer {
    service: Arc<Mutex<Service>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct LintInput {
    /// The commit, all 40 digits. It has to be pushed.
    hash: String,
}

#[tool_router]
impl LintServer {
    pub fn new(service: Service) -> Self {
        Self {
            service: Arc::new(Mutex::new(service)),
        }
    }

    #[tool(
        name = "lint",
        description = "Lint a pushed commit. The first word is PASSED, FAILED, or INCOMPLETE if \
                       something wasn't looked at, and the line says by which rules. A commit \
                       that was linted before isn't again, whoever asks.",
        annotations(read_only_hint = true)
    )]
    async fn lint(&self, Parameters(input): Parameters<LintInput>) -> Result<String, String> {
        let service = self.service.clone();
        tokio::task::spawn_blocking(move || {
            // What a panic left is on the disk, where it is whole or not there.
            let mut service = service.lock().unwrap_or_else(PoisonError::into_inner);
            service.ask(&input.hash)
        })
        .await
        .map_err(|e| format!("the lint broke: {e}"))?
        .map(|said| said.text())
        .map_err(|e| format!("{e:#}"))
    }
}

#[tool_handler]
impl ServerHandler for LintServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(NAME, VERSION))
    }
}

/// `named`: the names it answers to beside this machine's own, with a comma between.
pub fn router(server: LintServer, named: &str) -> Router {
    let mut hosts = StreamableHttpServerConfig::default().allowed_hosts;
    let named = named.split(',').map(str::trim).filter(|h| !h.is_empty());
    hosts.extend(named.map(str::to_string));
    let service: StreamableHttpService<LintServer, LocalSessionManager> =
        StreamableHttpService::new(
            move || Ok(server.clone()),
            Default::default(),
            // Without sessions, so a restart is no matter to a caller.
            StreamableHttpServerConfig::default()
                .with_legacy_session_mode(false)
                .with_allowed_hosts(hosts),
        );
    Router::new().nest_service("/mcp", service)
}

/// The bucket's.
fn login() -> anyhow::Result<String> {
    if let Ok(login) = std::env::var("LINT_S3_LOGIN") {
        return Ok(login);
    }
    let file = std::env::var("LINT_S3_LOGIN_FILE")
        .context("store needs LINT_S3_LOGIN, or LINT_S3_LOGIN_FILE with a file that has it")?;
    std::fs::read_to_string(&file).with_context(|| format!("LINT_S3_LOGIN_FILE={file}"))
}

pub async fn run() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new("info,rmcp=warn"))
        .with_target(false)
        .with_ansi(false)
        .init();
    let need = |name: &str| std::env::var(name).with_context(|| format!("{name} isn't set"));
    let config = Config::load(need("LINT_CONFIG")?.as_ref())?;
    let (tools, repos) = (config.tools.len(), config.repos.len());
    let data = PathBuf::from(need("LINT_DATA")?);
    // Its clients wait where they are, which isn't for this runtime's own threads.
    let service = tokio::task::spawn_blocking(move || {
        let store: Box<dyn Store> = match &config.store {
            Some(s3) => Box::new(Bucket::new(s3, &login()?)?),
            None => Box::new(Directory::new(data.join("store"))?),
        };
        Service::new(config, data, store)
    })
    .await??;
    let address = std::env::var("LINT_MCP_LISTEN").unwrap_or_else(|_| DEFAULT_LISTEN.into());
    let hosts = std::env::var("MCP_ALLOWED_HOSTS").unwrap_or_default();
    let listener = tokio::net::TcpListener::bind(&address)
        .await
        .with_context(|| format!("can't listen on LINT_MCP_LISTEN={address}"))?;
    info!(
        "botwork-mcp-lint {}",
        botwork_version::format_full(VERSION, botwork_version::GIT_SHA)
    );
    info!("[{NAME}] starting on {address}/mcp, with {tools} tools for {repos} repositories");
    axum::serve(listener, router(LintServer::new(service), &hosts)).await?;
    Ok(())
}
