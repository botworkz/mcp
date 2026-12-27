#[tokio::main]
async fn main() -> anyhow::Result<()> {
    botwork_mcp_lint::run().await
}
