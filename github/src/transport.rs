use std::sync::Once;

use anyhow::Context;
use axum::{
    body::Body,
    http::{uri::Authority, Request},
    middleware::{from_fn, Next},
    response::Response,
    Router,
};
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tracing::info;
use tracing_subscriber::EnvFilter;

use crate::server::{GithubServer, NAME};

/// The repository's VERSION, as it was when this was built.
const VERSION: &str = include_str!("../../VERSION").trim_ascii();

/// Nothing checks who calls, so only this host can, unless GITHUB_MCP_LISTEN says
/// otherwise. The images do, for their published port.
const DEFAULT_LISTEN: &str = "127.0.0.1:8000";

/// The names that a server is reached by, and the web pages that may call it.
#[derive(Debug, Clone)]
pub(crate) struct Allowed {
    hosts: Vec<String>,
    origins: Vec<String>,
}

impl Allowed {
    /// This machine's own names always, and those of MCP_ALLOWED_HOSTS with them. There is no
    /// value for all names: a web page could then have its own lead here, and use the login.
    pub(crate) fn from_vars(var: impl Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        let list = |name| {
            let value = var(name).unwrap_or_default();
            let items = value.split(',').map(str::trim).filter(|s| !s.is_empty());
            items.map(str::to_string).collect::<Vec<_>>()
        };
        let named = list("MCP_ALLOWED_HOSTS");
        for host in &named {
            let is_one = !host.contains(['*', '/', '@']) && host.parse::<Authority>().is_ok();
            anyhow::ensure!(
                is_one,
                "MCP_ALLOWED_HOSTS has {host:?}, which is no `host` or `host:port`"
            );
        }
        let origins = list("MCP_ALLOWED_ORIGINS");
        for origin in &origins {
            anyhow::ensure!(
                origin.contains("://"),
                "MCP_ALLOWED_ORIGINS has {origin:?}, which has no scheme, such as https://"
            );
        }
        let mut hosts = StreamableHttpServerConfig::default().allowed_hosts;
        hosts.extend(named);
        Ok(Self { hosts, origins })
    }
}

/// A line for each request, without its headers and body: they carry file contents,
/// comments and the names of private repositories.
pub async fn request_logging_middleware(request: Request<Body>, next: Next) -> Response {
    let (method, path) = (request.method().clone(), request.uri().path().to_string());
    let response = next.run(request).await;
    info!("[{NAME}] {method} {path} -> {}", response.status());
    response
}

fn build_router(server: GithubServer) -> Router {
    let allowed = server.allowed.clone();
    // No sessions: each request stands alone, and says by itself who calls.
    let service: StreamableHttpService<GithubServer, LocalSessionManager> =
        StreamableHttpService::new(
            move || Ok(server.clone()),
            Default::default(),
            StreamableHttpServerConfig::default()
                .with_legacy_session_mode(false)
                .with_allowed_hosts(allowed.hosts)
                .with_allowed_origins(allowed.origins),
        );

    Router::new()
        .nest_service("/mcp", service)
        .layer(from_fn(request_logging_middleware))
}

pub async fn serve_with_listener(
    server: GithubServer,
    listener: TcpListener,
    shutdown: CancellationToken,
) -> anyhow::Result<()> {
    axum::serve(listener, build_router(server))
        .with_graceful_shutdown(async move { shutdown.cancelled_owned().await })
        .await?;
    Ok(())
}

pub async fn run() -> anyhow::Result<()> {
    init_logging();
    let server = GithubServer::from_env()?;
    let login = server.client.login();
    let router = build_router(server);
    let address = std::env::var("GITHUB_MCP_LISTEN").unwrap_or_else(|_| DEFAULT_LISTEN.to_string());
    let listener = TcpListener::bind(&address)
        .await
        .with_context(|| format!("can't listen on GITHUB_MCP_LISTEN={address}"))?;
    info!(
        "botwork-mcp-github {}",
        botwork_version::format_full(VERSION, botwork_version::GIT_SHA)
    );
    info!("[{NAME}] starting on {address}/mcp, {login}");

    axum::serve(listener, router).await?;
    Ok(())
}

pub fn init_logging() {
    static INIT: Once = Once::new();

    INIT.call_once(|| {
        let env_filter = EnvFilter::new("info,hyper=warn,tower=warn,rmcp=warn,axum=warn");
        let _ = tracing_subscriber::fmt()
            .with_env_filter(env_filter)
            .with_target(false)
            .with_level(false)
            .without_time()
            .with_ansi(false)
            .try_init();
    });
}
