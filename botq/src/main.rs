use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let done = match &args[..] {
        [] => botwork_mcp_botq::run(),
        // `git push` runs it like this, in place of ssh.
        [door, host, words] if door == "door" => botwork_mcp_botq::door(host, words),
        _ => Err(anyhow::anyhow!("no arguments are expected")),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("botwork-mcp-botq: {e:#}");
            ExitCode::FAILURE
        }
    }
}
