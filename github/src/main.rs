#[tokio::main]
async fn main() -> anyhow::Result<()> {
    botwork_mcp_github::run().await
}
