//! An MCP server for queueing botq jobs and waiting for their results.

mod server;

use std::{net::SocketAddr, time::Duration};

use anyhow::Context;
use botq_client::api::{Address, Api};
use tokio::signal::unix::{signal, SignalKind};
use tracing::{info, warn};

pub use server::{router, Botq};

/// The repository's VERSION at build time.
const VERSION: &str = include_str!("../../VERSION").trim_ascii();
const NAME: &str = "mcp-botq";
const DEFAULT_LISTEN: &str = "127.0.0.1:8000";

fn address() -> anyhow::Result<Address> {
    let said =
        std::env::var("BOTQ").context("BOTQ is not set: expected the address of botq's API")?;
    let address = said.parse::<Address>().map_err(anyhow::Error::msg);
    address.with_context(|| format!("BOTQ={said}"))
}

pub fn run() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new("info,rmcp=warn"))
        .with_target(false)
        .with_ansi(false)
        .init();
    let listen = std::env::var("BOTQ_MCP_LISTEN").unwrap_or_else(|_| DEFAULT_LISTEN.into());
    let at = listen
        .parse::<SocketAddr>()
        .with_context(|| format!("BOTQ_MCP_LISTEN={listen}"))?;
    let api = Api {
        address: address()?,
        patience: Duration::from_secs(60),
    };
    let runtime = tokio::runtime::Runtime::new()?;
    let ended = runtime.block_on(async {
        // The first process of a container only gets the signals that it handles.
        let mut term = signal(SignalKind::terminate()).context("can't handle SIGTERM")?;
        let mut int = signal(SignalKind::interrupt()).context("can't handle SIGINT")?;
        let listener = tokio::net::TcpListener::bind(at)
            .await
            .with_context(|| format!("can't listen on BOTQ_MCP_LISTEN={listen}"))?;
        info!(
            "botwork-mcp-botq {}",
            botwork_version::format_full(VERSION, botwork_version::GIT_SHA)
        );
        let at = listener.local_addr()?;
        if !at.ip().is_loopback() {
            warn!("listening on {at}: anyone who can connect can queue jobs and read their logs");
        }
        info!("[{NAME}] starting on {at}/mcp");
        let name = tokio::select! {
            served = axum::serve(listener, router(Botq::new(api))) => return Ok(served?),
            _ = term.recv() => "SIGTERM",
            _ = int.recv() => "SIGINT",
        };
        info!("{name}: stopping");
        Ok(())
    });
    // Not by dropping it, which would wait for the threads of open `wait` calls.
    runtime.shutdown_background();
    ended
}
