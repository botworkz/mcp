//! An MCP server for queueing botq jobs and waiting for their results.

mod server;

use std::{net::SocketAddr, time::Duration};

use anyhow::{ensure, Context};
use botq_client::api::{Address, Api};
use tracing::info;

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

/// The transport for `git push`, which runs this program in place of ssh.
pub fn door(host: &str, words: &str) -> anyhow::Result<()> {
    Ok(botq_client::commit::door(&address()?, host, words)?)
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
    // There is no authentication, and it can read whatever its user can.
    ensure!(
        at.ip().is_loopback(),
        "BOTQ_MCP_LISTEN={listen}: must be a loopback address"
    );
    let api = Api {
        address: address()?,
        patience: Duration::from_secs(60),
    };
    tokio::runtime::Runtime::new()?.block_on(async {
        let listener = tokio::net::TcpListener::bind(at)
            .await
            .with_context(|| format!("can't listen on BOTQ_MCP_LISTEN={listen}"))?;
        info!(
            "botwork-mcp-botq {}",
            botwork_version::format_full(VERSION, botwork_version::GIT_SHA)
        );
        info!("[{NAME}] starting on {}/mcp", listener.local_addr()?);
        axum::serve(listener, router(Botq::new(api))).await?;
        Ok(())
    })
}
